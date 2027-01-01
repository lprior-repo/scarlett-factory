use axum::http::HeaderValue;

use super::*;
use crate::units::parity::principal::PrincipalKind;

const A: &str = "11111111-1111-1111-1111-111111111111";
const B: &str = "22222222-2222-2222-2222-222222222222";

fn with_header(values: &[&str]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for value in values {
        if let Ok(value) = HeaderValue::from_str(value) {
            map.append(HEADER, value);
        }
    }
    map
}

fn token(projects: &[&str]) -> ApiPrincipal {
    ApiPrincipal::for_test("org", "user", projects, PrincipalKind::Token)
}

#[test]
fn header_selects_one_of_the_credentials_projects() {
    let principal = token(&[A, B]);
    assert_eq!(choose(&principal, &with_header(&[B])), Ok(B.to_owned()));
}

#[test]
fn a_project_the_credential_does_not_name_reads_as_unknown() {
    let principal = token(&[A]);
    let not_named = choose(&principal, &with_header(&[B]));
    let garbage = choose(&principal, &with_header(&["nope"]));
    assert_eq!(not_named, Err(ApiError::not_found("Project not found")));
    assert_eq!(not_named, garbage);
}

#[test]
fn the_only_project_is_used_without_a_header() {
    assert_eq!(choose(&token(&[A]), &HeaderMap::new()), Ok(A.to_owned()));
}

#[test]
fn several_projects_need_a_header_or_a_default() {
    let several = token(&[A, B]);
    assert_eq!(
        choose(&several, &HeaderMap::new()),
        Err(ApiError::ProjectRequired)
    );
    assert_eq!(
        choose(&several.with_default_project(B), &HeaderMap::new()),
        Ok(B.to_owned())
    );
}

#[test]
fn no_projects_and_no_default_is_the_typed_400() {
    assert_eq!(
        choose(&token(&[]), &HeaderMap::new()),
        Err(ApiError::ProjectRequired)
    );
    assert_eq!(ApiError::ProjectRequired.status().as_u16(), 400);
}

#[test]
fn repeated_header_is_a_bad_request() {
    assert!(matches!(
        choose(&token(&[A, B]), &with_header(&[A, B])),
        Err(ApiError::BadRequest(_))
    ));
}

#[test]
fn header_beats_the_default() {
    let principal = token(&[A, B]).with_default_project(A);
    assert_eq!(choose(&principal, &with_header(&[B])), Ok(B.to_owned()));
}
