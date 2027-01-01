use serde_json::json;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn fabro_query_defaults_and_clamps() -> TestResult {
    let default = PageRequest::from_fabro_query(None)?;
    assert_eq!((default.limit(), default.offset()), (20, 0));
    let big = PageRequest::from_fabro_query(Some("page%5Blimit%5D=5000&page[offset]=99999999"))?;
    assert_eq!((big.limit(), big.offset()), (100, 1_000_000));
    let zero = PageRequest::from_fabro_query(Some("page[limit]=0"))?;
    assert_eq!(zero.limit(), 1);
    assert_eq!(zero.fetch_limit(), 2);
    Ok(())
}

#[test]
fn fabro_query_rejects_non_numbers() {
    for query in ["page[limit]=abc", "page[offset]=-1", "page[limit]=1.5"] {
        assert!(
            matches!(
                PageRequest::from_fabro_query(Some(query)),
                Err(ApiError::BadRequest(_))
            ),
            "{query}"
        );
    }
}

#[test]
fn fetched_rows_report_has_more_from_the_extra_row() -> TestResult {
    let request = PageRequest::new(2, 0);
    let more = Page::fetched(vec![1, 2, 3], request, None);
    assert_eq!(more.items(), &[1, 2]);
    assert!(more.has_more());
    let last = Page::fetched(vec![1, 2], request, Some(2));
    assert!(!last.has_more());
    assert_eq!(last.total(), Some(2));
    Ok(())
}

#[test]
fn fabro_body_matches_the_envelope() -> TestResult {
    let page = Page::fetched(vec!["a", "b", "c"], PageRequest::new(2, 0), None);
    assert_eq!(
        page.fabro_body()?,
        json!({"data":["a","b"],"meta":{"has_more":true}})
    );
    let counted = Page::counted(vec!["a"], 1, 0);
    assert_eq!(
        counted.fabro_body()?,
        json!({"data":["a"],"meta":{"has_more":false,"total":1}})
    );
    Ok(())
}

#[test]
fn mastra_body_keeps_the_page_shape() -> TestResult {
    let request = MastraPageRequest::from_query(Some("page=1&perPage=2"), None)?;
    assert_eq!((request.offset(), request.limit()), (2, Some(2)));
    let page = Page::counted(vec!["c", "d"], 5, request.offset());
    assert_eq!(
        page.mastra_body("agents", request)?,
        json!({"agents":["c","d"],"total":5,"page":1,"perPage":2,"hasMore":true})
    );
    let last = Page::counted(vec!["e"], 5, 4);
    let last_request = MastraPageRequest::from_query(Some("page=2&perPage=2"), None)?;
    assert_eq!(
        last.mastra_body("agents", last_request)?["hasMore"],
        json!(false)
    );
    Ok(())
}

#[test]
fn mastra_without_per_page_reports_false() -> TestResult {
    let request = MastraPageRequest::from_query(None, None)?;
    assert_eq!(request.limit(), None);
    let page = Page::counted(vec![1, 2], 2, 0);
    assert_eq!(
        page.mastra_body("items", request)?,
        json!({"items":[1,2],"total":2,"page":0,"perPage":false,"hasMore":false})
    );
    let defaulted = MastraPageRequest::from_query(None, Some(10))?;
    assert_eq!(defaulted.per_page(), PerPage::Count(10));
    Ok(())
}

#[test]
fn mastra_rejects_negative_fractional_and_text() {
    for (query, message) in [
        ("page=-1", "Too small: expected number to be >=0"),
        ("perPage=2.5", "Invalid input: expected int, received number"),
        ("page=abc", "Invalid input: expected number, received NaN"),
    ] {
        match MastraPageRequest::from_query(Some(query), None) {
            Err(ApiError::Validation { context, issues }) => {
                assert_eq!(context, Context::Query);
                assert_eq!(issues.len(), 1);
                assert_eq!(issues[0].message, message, "{query}");
            }
            other => panic!("{query}: {other:?}"),
        }
    }
}

#[test]
fn mastra_body_without_total_is_an_internal_error() {
    let page = Page::fetched(vec![1], PageRequest::new(1, 0), None);
    let request = MastraPageRequest::from_query(None, None).ok();
    assert!(matches!(
        request.map(|request| page.mastra_body("k", request)),
        Some(Err(ApiError::Internal(_)))
    ));
}
