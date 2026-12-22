use crate::memory::js;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supersession<'a> {
    Undefined,
    Null,
    Id(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnedRecord<'a> {
    pub id: &'a str,
    pub superseded_by: Supersession<'a>,
}

pub fn is_reflection_applied(
    returned: ReturnedRecord<'_>,
    new_record_id: &str,
    reflected_record_id: &str,
) -> bool {
    if returned.id == new_record_id {
        return true;
    }
    returned.superseded_by == Supersession::Undefined && returned.id != reflected_record_id
}

pub fn buffered_activation_text(
    buffered_reflection: &str,
    observations: &str,
    reflected_line_count: usize,
) -> String {
    let unreflected = if reflected_line_count == 0 {
        observations
    } else {
        observations
            .match_indices('\n')
            .nth(reflected_line_count - 1)
            .map_or("", |(index, _)| &observations[index + 1..])
    };
    let unreflected = js::trim(unreflected);
    if unreflected.is_empty() {
        buffered_reflection.to_owned()
    } else {
        format!("{buffered_reflection}\n\n{unreflected}")
    }
}
