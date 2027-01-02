use crate::extract::Extracted;
use crate::source::Source;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Status {
    Pending,
    Covered,
    ProposedExclusion,
    ApprovedExclusion,
    Defect,
}

pub const STATUSES: [Status; 5] = [
    Status::Pending,
    Status::Covered,
    Status::ProposedExclusion,
    Status::ApprovedExclusion,
    Status::Defect,
];

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Covered => "covered",
            Status::ProposedExclusion => "proposed-exclusion",
            Status::ApprovedExclusion => "approved-exclusion",
            Status::Defect => "defect",
        }
    }

    pub fn parse(text: &str) -> Option<Status> {
        STATUSES.into_iter().find(|status| status.name() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub source: Source,
    pub status: Status,
    pub area: String,
    pub location: String,
    pub title: String,
    pub tests: Vec<String>,
    pub notes: String,
}

const SEPARATOR: &str = " | ";
const EMPTY: &str = "-";
const FIELDS: usize = 7;

fn render_field(text: &str) -> &str {
    if text.is_empty() { EMPTY } else { text }
}

fn parse_field(text: &str) -> String {
    if text == EMPTY {
        String::new()
    } else {
        text.to_string()
    }
}

impl Row {
    pub fn pending(extracted: &Extracted) -> Row {
        Row {
            id: format!("{}:{}", extracted.source.name(), extracted.key),
            source: extracted.source,
            status: Status::Pending,
            area: extracted.area.to_string(),
            location: extracted.location.to_string(),
            title: extracted.title.to_string(),
            tests: Vec::new(),
            notes: String::new(),
        }
    }

    pub fn render(&self) -> String {
        let tests = self.tests.join(",");
        [
            self.id.as_str(),
            self.status.name(),
            self.area.as_str(),
            render_field(&self.location),
            render_field(&self.title),
            render_field(&tests),
            render_field(&self.notes),
        ]
        .join(SEPARATOR)
    }

    pub fn parse(line: &str) -> Result<Row, String> {
        let mut parts = line.splitn(FIELDS, SEPARATOR);
        let (
            Some(id),
            Some(status),
            Some(area),
            Some(location),
            Some(title),
            Some(tests),
            Some(notes),
        ) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        )
        else {
            return Err(format!("expected {FIELDS} fields separated by ' | '"));
        };
        let source = Source::of_id(id).ok_or_else(|| format!("unknown source in id '{id}'"))?;
        let status = Status::parse(status).ok_or_else(|| format!("unknown status '{status}'"))?;
        Ok(Row {
            id: id.to_string(),
            source,
            status,
            area: area.to_string(),
            location: parse_field(location),
            title: parse_field(title),
            tests: parse_field(tests)
                .split(',')
                .filter(|test| !test.is_empty())
                .map(str::to_string)
                .collect(),
            notes: parse_field(notes),
        })
    }
}
