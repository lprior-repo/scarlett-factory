
use scarlett_runtime::memory::om::reflector::{compression_guidance};

#[test]
fn compression_guidance_levels_match_original() {
    assert_eq!(compression_guidance(0), "");
    assert_eq!(
        compression_guidance(1),
        include_str!("fixtures/om/prompts/compression-guidance-1.txt")
    );
    assert_eq!(
        compression_guidance(2),
        include_str!("fixtures/om/prompts/compression-guidance-2.txt")
    );
    assert_eq!(
        compression_guidance(3),
        include_str!("fixtures/om/prompts/compression-guidance-3.txt")
    );
    assert_eq!(
        compression_guidance(4),
        include_str!("fixtures/om/prompts/compression-guidance-4.txt")
    );
}
