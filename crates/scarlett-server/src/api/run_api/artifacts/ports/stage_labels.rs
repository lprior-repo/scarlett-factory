use super::StageId;

#[test]
fn artifact_labels_preserve_node_paths() {
    for node in ["unit/e0", "unit/verify/e2", "unit/east"] {
        let value = format!("{node}@1");
        let stage = StageId::parse(&value).unwrap();
        assert_eq!(stage.node_id(), node);
        assert_eq!(stage.to_string(), value);
    }
}

#[test]
fn archive_keeps_artifacts_from_nodes_with_numeric_path_suffixes() {
    use super::{Artifact, ArtifactSource, RunId, RunProjection};
    use super::super::archive::latest_run_artifacts;

    let stage = StageId::parse("unit/e0@1").unwrap();
    let projection = RunProjection {
        stages: vec![stage.clone()],
        boundary_nodes: vec!["unit".to_owned()],
        captures: vec![],
        archived: false,
    };
    let artifact = Artifact {
        stage_id: stage,
        retry: 1,
        relative_path: "result.txt".to_owned(),
        size: 3,
        source: ArtifactSource::Historical,
    };
    let selected = latest_run_artifacts(
        RunId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        vec![artifact.clone()],
        &projection,
    );
    assert_eq!(selected, vec![artifact]);
}
