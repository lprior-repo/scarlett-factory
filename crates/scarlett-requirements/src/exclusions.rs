use crate::error::{RequirementError, Result, io_error};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub const EXCLUSIONS_FILE: &str = "requirements/exclusions.txt";
const USER: &str = "user";

#[derive(Debug, Default)]
pub struct Exclusions {
    user_rulings: HashSet<String>,
    rows: BTreeMap<String, String>,
}

impl Exclusions {
    pub fn load(docs: &Path) -> Result<Exclusions> {
        let path = docs.join(EXCLUSIONS_FILE);
        let text = std::fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        Exclusions::parse(&path, &text)
    }

    pub fn parse(path: &Path, text: &str) -> Result<Exclusions> {
        let mut rulings = HashSet::new();
        let mut exclusions = Exclusions::default();
        for (index, line) in text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
        {
            let fail = |reason: &str| RequirementError::Input {
                path: path.to_path_buf(),
                line: index + 1,
                reason: reason.to_string(),
            };
            let mut words = line.splitn(5, ' ');
            match (
                words.next(),
                words.next(),
                words.next(),
                words.next(),
                words.next(),
            ) {
                (Some("ruling"), Some(id), Some(by), Some(_date), Some(_text)) => {
                    if !rulings.insert(id.to_string()) {
                        return Err(fail("ruling is declared twice"));
                    }
                    if by == USER {
                        exclusions.user_rulings.insert(id.to_string());
                    }
                }
                (Some("exclude"), Some(ruling), Some(_), ..) => {
                    let row = line
                        .splitn(3, ' ')
                        .last()
                        .ok_or_else(|| fail("exclude names no row"))?;
                    if !rulings.contains(ruling) {
                        return Err(fail("exclude cites a ruling that is not declared above it"));
                    }
                    if exclusions
                        .rows
                        .insert(row.to_string(), ruling.to_string())
                        .is_some()
                    {
                        return Err(fail("row is excluded twice"));
                    }
                }
                _ => {
                    return Err(fail(
                        "expected 'ruling ID WHO DATE TEXT' or 'exclude RULING ROW-ID'",
                    ));
                }
            }
        }
        Ok(exclusions)
    }

    pub fn user_ruling(&self, row: &str) -> Option<&str> {
        self.rows
            .get(row)
            .map(String::as_str)
            .filter(|ruling| self.user_rulings.contains(*ruling))
    }

    pub fn row_ids(&self) -> impl Iterator<Item = &str> {
        self.rows.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::Exclusions;
    use std::path::Path;

    fn parse(text: &str) -> Option<Exclusions> {
        Exclusions::parse(Path::new("x"), text).ok()
    }

    #[test]
    fn only_user_rulings_approve_a_row() {
        let text = "ruling U-3 user 2027-01-01 excluded worker routes\nruling O-1 orchestrator 2027-01-01 later\nexclude U-3 run-api-api:GET /a b\nexclude O-1 run-api-api:GET /c\n";
        let parsed = parse(text);
        let ruling = |row: &str| {
            parsed
                .as_ref()
                .and_then(|found| found.user_ruling(row).map(str::to_string))
        };
        assert_eq!(ruling("run-api-api:GET /a b"), Some("U-3".to_string()));
        assert_eq!(ruling("run-api-api:GET /c"), None);
        assert_eq!(ruling("run-api-api:GET /a"), None);
    }

    #[test]
    fn undeclared_rulings_and_repeated_rows_are_rejected() {
        assert!(parse("exclude U-9 run-api-api:GET /a\n").is_none());
        assert!(
            parse("ruling U-3 user 2027-01-01 x\nexclude U-3 a:b\nexclude U-3 a:b\n").is_none()
        );
    }
}
