use scarlett_flow::yaml;

const SOURCE: &str = "version: scarlett/v1
steps:
  - id: outer
    together:
      branches:
        - label: l
          steps:
            - id: p
              set: {output: first, value: '1'}
            - id: inner
              needs: []
              together:
                branches:
                  - label: x
                    steps:
                      - id: q
                        set: {output: second, value: '2'}
        - label: r
          steps:
            - id: s
              set: {output: third, value: '3'}
  - id: done
    finish: {result: third}
";

#[test]
fn nested_together_with_needs_is_rejected_with_its_line() -> Result<(), Box<dyn std::error::Error>> {
    let Err(error) = yaml::load(SOURCE) else {
        return Err("admitted a nested together with needs".into());
    };
    let expected = SOURCE.lines().position(|line| line.contains("id: inner")).ok_or("marker")? + 1;
    assert!(error.line >= expected - 1 && error.line <= expected + 1, "{error}");
    Ok(())
}
