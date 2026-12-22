use std::{error::Error, io};

use scarlett_runtime::memory::om::reflector::{
    ExtractorSet, build_reflector_prompt, build_reflector_system_prompt, compression_guidance,
    parse_reflector_section_xml, validate_compression,
};
use serde_json::Value;





type TestResult = Result<(), Box<dyn Error>>;

fn fixture(source: &str) -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(source)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, io::Error> {
    value[key]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("fixture field `{key}` is not a string")))
}

fn extractor_set(name: &str) -> Result<ExtractorSet, io::Error> {
    match name {
        "empty" => Ok(ExtractorSet::Empty),
        "unconfigured" => Ok(ExtractorSet::Unconfigured),
        other => Err(io::Error::other(format!("unknown extractor set {other:?}"))),
    }
}



#[test]
fn compression_guidance_levels_match_original() {
    assert_eq!(compression_guidance(0), "");
    assert_eq!(
        compression_guidance(1),
        include_str!("parity/om/prompts/compression-guidance-1.txt")
    );
    assert_eq!(
        compression_guidance(2),
        include_str!("parity/om/prompts/compression-guidance-2.txt")
    );
    assert_eq!(
        compression_guidance(3),
        include_str!("parity/om/prompts/compression-guidance-3.txt")
    );
    assert_eq!(
        compression_guidance(4),
        include_str!("parity/om/prompts/compression-guidance-4.txt")
    );
}




