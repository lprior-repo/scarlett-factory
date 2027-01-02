use super::*;

/// GitLab pages 100 notes per page; 20 pages is a generous bound for review notes.
const NOTE_PAGE_SIZE: &str = "100";
const NOTE_PAGE_SIZE_N: usize = 100;
const MAX_NOTE_PAGES: usize = 20;

impl DirectGitLab {
    /// The head commit of an open merge request; `None` when it is no longer open.
    pub(in crate::units) async fn merge_request_head(
        &self,
        project: &str,
        iid: u64,
    ) -> Result<Option<String>, String> {
        self.native_review_head(project, iid, None).await
    }

    pub(in crate::units) async fn native_review_head(
        &self,
        project: &str,
        iid: u64,
        group: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mr = self
            .read_required_project(project, &["merge_requests", &iid.to_string()], &[])
            .await
            .map_err(StatusResponse::message)?;
        let Some(mr) = mr else {
            return Err(format!("GitLab merge request {iid} returned no body"));
        };
        // The card may have no URL, or an out-of-date one after a transfer.
        if group.is_some() && self.serves("gitlab.com") {
            let url = mr["web_url"]
                .as_str()
                .and_then(|raw| url::Url::parse(raw).ok())
                .filter(|url| url.host_str() == Some("gitlab.com"))
                .ok_or_else(|| "GitLab merge request missing canonical URL".to_owned())?;
            if crate::gitlab_group_review::covers(
                group,
                "gitlab.com",
                url.path().trim_start_matches('/'),
            ) {
                return Ok(None);
            }
        }
        match mr.get("state").and_then(Value::as_str) {
            Some("opened") => Ok(Some(
                mr.get("sha")
                    .and_then(Value::as_str)
                    .filter(|sha| !sha.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("GitLab merge request {iid} is missing its head sha"))?,
            )),
            Some("closed" | "merged" | "locked") => Ok(None),
            other => Err(format!(
                "GitLab merge request {iid} has an unexpected state: {}",
                other.unwrap_or("(missing)")
            )),
        }
    }

    /// Keeps exactly one note containing `marker`: updates ours or creates it.
    pub(in crate::units) async fn upsert_note(
        &self,
        project: &str,
        iid: u64,
        marker: &str,
        body: &str,
        reviewed_head: &str,
    ) -> Result<bool, String> {
        let username = self.current_username().await.ok_or_else(|| {
            "GitLab token user lookup failed; refusing to post a review note".to_owned()
        })?;
        let existing = self.find_own_note(project, iid, marker, &username).await?;
        // A push can arrive while we page through the discussion. Recheck at
        // the write boundary, including when reconciling an uncertain write.
        let current = |sha: &str| sha.eq_ignore_ascii_case(reviewed_head);
        if !self
            .merge_request_head(project, iid)
            .await?
            .as_deref()
            .is_some_and(current)
        {
            return Ok(false);
        }
        if existing.as_ref().is_some_and(|(_, text)| text == body) {
            return Ok(true);
        }
        self.write_note(
            project,
            iid,
            existing.map(|(id, _)| id),
            &json!({"body": body}),
        )
        .await?;
        Ok(self
            .merge_request_head(project, iid)
            .await?
            .as_deref()
            .is_some_and(current))
    }

    /// Pages through the MR notes for a non-system note containing `marker`
    /// authored by the token's own user. Any listing failure is an `Err`, so a
    /// caller retrying after a timed-out write can never POST a duplicate.
    async fn find_own_note(
        &self,
        project: &str,
        iid: u64,
        marker: &str,
        username: &str,
    ) -> Result<Option<(u64, String)>, String> {
        for page in 1..=MAX_NOTE_PAGES {
            let notes = self
                .read_required_project(
                    project,
                    &["merge_requests", &iid.to_string(), "notes"],
                    &[("per_page", NOTE_PAGE_SIZE), ("page", &page.to_string())],
                )
                .await
                .map_err(StatusResponse::message)?;
            let Some(Value::Array(notes)) = notes else {
                return Err(format!(
                    "GitLab merge request {iid} notes response is not an array"
                ));
            };
            let count = notes.len();
            for note in notes {
                if note.get("system").and_then(Value::as_bool).unwrap_or(false) {
                    continue;
                }
                let Some(text) = note.get("body").and_then(Value::as_str) else {
                    continue;
                };
                if !text.contains(marker) {
                    continue;
                }
                let author = note
                    .get("author")
                    .and_then(|author| author.get("username"))
                    .and_then(Value::as_str);
                let Some(author) = author else { continue };
                if !usernames_match(author, username) {
                    continue;
                }
                let Some(id) = note.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                return Ok(Some((id, text.to_owned())));
            }
            if count < NOTE_PAGE_SIZE_N {
                return Ok(None);
            }
        }
        Err(format!(
            "GitLab merge request {iid} has more than {} notes; refusing to guess \
             whether our note already exists",
            MAX_NOTE_PAGES * NOTE_PAGE_SIZE_N
        ))
    }

    async fn write_note(
        &self,
        project: &str,
        iid: u64,
        note_id: Option<u64>,
        payload: &Value,
    ) -> Result<(), String> {
        let iid = iid.to_string();
        let mut url = self.projects_url.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| "GitLab project API URL is invalid".to_owned())?;
            segments
                .push(project)
                .push("merge_requests")
                .push(&iid)
                .push("notes");
            if let Some(note_id) = note_id {
                segments.push(&note_id.to_string());
            }
        }
        let payload = serde_json::to_vec(payload)
            .map_err(|_| "GitLab review note payload could not be encoded".to_owned())?;
        let mut permit = crate::gitlab_pacing::acquire(&self.endpoint_host).await?;
        let response = self
            .client
            .request(
                if note_id.is_some() {
                    Method::PUT
                } else {
                    Method::POST
                },
                url,
            )
            .header(ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/json")
            .header("private-token", self.token.clone())
            .body(payload)
            .send()
            .await
            .map_err(|error| fetch_message(&error, "fetch failed").to_owned())?;
        let status = response.status();
        permit.observe(
            status.as_u16(),
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
        );
        let mut response = response;
        let bytes = match bounded_body(&mut response).await {
            Ok(bytes) => bytes,
            Err(_) if !status.is_success() => Vec::new(),
            Err(message) => return Err(message.to_owned()),
        };
        if !status.is_success() {
            let token = String::from_utf8_lossy(self.token.as_bytes());
            let message = redact(extract_error(status, &bytes), &token);
            return Err(format!(
                "GitLab review note write failed ({}): {message}",
                status.as_u16()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "factory-gitlab-notes-tests.rs"]
mod tests;
