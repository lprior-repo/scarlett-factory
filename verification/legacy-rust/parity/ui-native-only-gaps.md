# Native-only Scarlett UI smoke

On 2026-12-13 the installed Rust server and Dioxus UI passed the Chromium smoke with **71 requests, zero failed requests and zero fallback calls**. The driver excludes a missing favicon from the failure count. The native server now initializes the empty PostgreSQL database with no usable PATH. This removes the npm startup and the writable Scarlett build directory from this smoke test.

I compared the run against one initialized by the shipped Node server. All three screenshots were byte-identical. The method, route, page, status and failure counts matched after removing query strings and normalizing UUIDs. Separate Chromium checks verified environment membership across reloads, narrow repository layout, factory switching, custom-provider recovery and session title errors. The custom-provider scenario used ten local fixture requests and the title scenario used one. Both recorded zero fallbacks.

The smoke covers onboarding, the two-factory settings picker, factory-scoped Models, the Work sidebar and the empty board index. It waits for the model controls and Available models before navigating away. Earlier runs left the page while requests were still in flight.

The earlier 173-request inventory at `12bdf33` covered a different scenario. Both endpoints it recorded as unavailable, `GET /auth/me` and `GET /web/config/providers`, returned 200 when checked directly against the installed release with and without native-only parity flags. The project-scoped `GET /web/config/models` also returned 200. This does not establish parity for every route in that inventory.

The GitLab repository fixture passed with a loopback provider. Chromium retried failed discovery and registration, switched between two projects, linked the selected one and verified the link after reload. This covers the native settings UI with synthetic credentials. Hosted GitLab was not exercised.

Run the smoke from the repository root after installing a candidate.

```sh
release="$HOME/.local/lib/scarlett-native/current"
bash rust/parity/run-ui-native-only-smoke.sh "$release/scarlett-native" "$release/ui"
```

The runner prints the path of the per-request evidence. The separate [browser acceptance scenario](README.md#dioxus-browser-acceptance) exercises live board updates, card edits, persisted history, settings and theme persistence.

## Interactive checks on 2026-12-13

The following checks used Chromium against the Rust server, a release Dioxus build and disposable PostgreSQL data. All test projects and cards were synthetic.

| Interaction | Observed result after the fix |
| --- | --- |
| Enter only spaces, then a name with leading and trailing spaces. Continue and go Back. | An inline error appears for whitespace. Back restores the trimmed name. |
| Create a second factory, switch back, and combine session filters for Created, Board, Mine and Done. | The empty filtered result is distinct from an empty project. Reset restores Activity, No grouping, Everyone and Any status. |
| Search for Chinese characters and for a literal plus sign and hash. | Both find the intended card. Creating outside the filter offers an immediate link to open the new item. |
| Open the create form with a card editor visible. Collapse and expand the form. | The form fields have distinct IDs. Both new-card fields retain their contents. |
| Leave a dirty card, edit its description in another tab and reopen it. | The unsaved title and original revision return. Save stays disabled until the user reviews or discards the edits. Reviewing preserves the new server description. Saving and reloading showed both changes at revision 4. |
| Try a 501-character title, then a 500-character title without spaces. | The former is rejected inline. The latter saves, wraps on the board and reopens. |
| Rename a custom board and clear its description. | The sidebar label changes immediately. Reload confirms the empty description. |
| Test a 320 by 640 viewport. | New board and Board settings initially overflowed by 17 and 57 CSS pixels. Both now fit the 305-pixel content width. Routing, card detail, Models, Repositories, Factory details, Skills and Connections also fit. |

The automated [browser scenario](../browser-parity/src/main.rs) checks the WASM response, invalid title rejection, an independent concurrent edit, HTTP 409 with both stored revisions unchanged, draft retention and explicit discard. In-memory drafts survive in-app navigation for an existing card. Closing the tab or reloading the document clears unsaved drafts. The UI checks do not exercise every integration or provider credential flow.

### Multi-board and concurrency checks

With a custom board in the same project, the Rust UI created a Work card and a custom card. The custom card advanced from `start` to `finish` and retained both history entries at revision 2 after reload. Renaming Work, cancelling reset and then confirming reset preserved the existing cards. The session sidebar showed the empty state. A title of 500 emoji also saved successfully.

Ten parallel manual creates in a fresh project initially returned success with just two distinct display numbers. Repeating this after the transaction fix produced ten cards numbered 1 through 10. The native smoke run recorded 68 requests, no failures and no fallback calls. The release Chromium scenario also finished without fallback.

### Release browser retest on 2026-12-13

The lifecycle scenario passed at 1200, 768, 390 and 320 CSS pixels in disposable Chromium sessions. The three smaller widths used a temporary Chrome DevTools viewport override. The checked-in scenario now measures the document width at 320 × 640 on the two-phase creation form and Work board settings. It fails on horizontal overflow. The scenario passed again with these assertions and no fallback.

Separate runs passed for linked repository inventory, environment membership changes and Factory switching, model pack editing, and custom endpoints. The repository fixture needs both GitHub and GitLab enabled. The model pack scenario needs the personal preferences cleared by the catalog replay. With synthetic credentials the provider fixture logged eight requests covering model discovery, a chat reply, edits and diagnostic failures. The browser also checked secret retention, scoped deletion and picker refresh. Each run reported zero fallback calls.

### Recovery from a missing phase

The original returns an empty catalog and a load problem for a Work board whose Intake phase points to a missing target. Previously the shell showed HTTP 501. The [Chromium regression](../browser-parity/src/main.rs) writes that configuration in its disposable project. It opens the Factory home page, checks the Repair Work link and the warning in settings at 320 pixels, resets Work, then reloads the home page. The Intake column must return and the repair link must disappear. The release run passed with no fallback calls.
