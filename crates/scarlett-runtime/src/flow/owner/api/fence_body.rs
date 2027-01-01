macro_rules! workflow_permits {
    ($fenced:ident, $expected:ident, $actual:ident) => {{
        let permitted = $actual >= 0 && (!$fenced || $expected == $actual);
        if permitted {
            assert!($actual >= 0);
            if $fenced {
                assert!($expected == $actual);
                assert!($expected >= 0);
            }
        }
        permitted
    }};
}
