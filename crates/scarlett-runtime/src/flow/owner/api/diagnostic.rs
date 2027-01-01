use std::fmt;

#[derive(Debug)]
pub struct SourceDiagnostic {
    reason: &'static str,
    location: Option<(usize, usize)>,
}

impl SourceDiagnostic {
    pub(in super::super) fn new(reason: &'static str) -> Self {
        Self {
            reason,
            location: None,
        }
    }

    pub(super) fn yaml(message: &str, line: usize, column: usize) -> Self {
        let reason = match message {
            "nodes must be a mapping" => "nodes must be a mapping",
            "invalid node count" => "invalid node count",
            "expected named node mapping" => "expected named node mapping",
            "unknown node" => "unknown node reference",
            _ if message.starts_with("unknown workflow key ") => "unknown workflow key",
            _ if message.starts_with("unknown node key: ") => "unknown node key",
            _ => "invalid workflow YAML",
        };
        Self {
            reason,
            location: Some((line.max(1), column.max(1))),
        }
    }

    pub(super) fn definition_message(&self) -> &'static str {
        match self.location {
            Some(_) => "invalid flow definition",
            None => self.reason,
        }
    }
}

impl fmt::Display for SourceDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)?;
        if let Some((line, column)) = self.location {
            write!(f, " at line {line}, column {column}")?;
        }
        Ok(())
    }
}

impl std::error::Error for SourceDiagnostic {}
