use super::cursor::encode_cursor;
use super::preview::fill_previews;
use super::read::TracePage;
use super::{Reply, resource_limit};
use serde_json::{Value, json};

pub(super) fn render_page(page: TracePage, binding: &str) -> Result<Value, String> {
    let mut traces = Vec::with_capacity(page.rows.len());
    let mut next = None;
    let row_count = page.rows.len();
    for (index, row) in page.rows.into_iter().enumerate() {
        let mut trace: serde_json::Map<String, Value> =
            serde_json::from_str(&row).map_err(|error| error.to_string())?;
        let sort = trace.remove("_sortAt");
        if page.has_more && index + 1 == row_count {
            let trace_id = trace
                .get("traceId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty());
            if let Some((trace_id, sort)) = trace_id.zip(sort) {
                next = Some(encode_cursor(binding, sort, trace_id));
            }
        }
        fill_previews(&mut trace);
        traces.push(trace);
    }
    Ok(json!({"traces": traces, "page": {"next": next}}))
}

pub(super) fn encode_page(page: &Value) -> Result<Reply, String> {
    struct CappedBody(Vec<u8>);
    impl std::io::Write for CappedBody {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > super::MAX_TRACE_BYTES - self.0.len() {
                return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut body = CappedBody(Vec::new());
    match serde_json::to_writer(&mut body, page) {
        Ok(()) => Ok(Reply::Encoded(body.0)),
        Err(error) if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) => {
            Ok(resource_limit())
        }
        Err(error) => Err(error.to_string()),
    }
}
