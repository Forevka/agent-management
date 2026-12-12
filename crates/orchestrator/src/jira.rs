//! Jira, per project, reached only through the orchestrator.
//!
//! The credential (an Atlassian email and API token, with the site URL, in a secrets-manager
//! folder) stays here: it is never written to a node, never put in a session's environment and
//! never shown to the brain, which gets tools instead. That is deliberate — the brain is
//! steerable by untrusted content and has a shell on its machine, so a token there would be
//! write access to the whole tracker for anything that can talk it into using it (see
//! `docs/plan.md`).
//!
//! Everything is scoped to the project's own Jira key: an issue of another project is refused
//! and every search is wrapped in `project = KEY AND (...)`, so one project's agents cannot
//! read or change another's tracker.
//!
//! Jira text is written by whoever can file a ticket, so what comes back is framed as untrusted
//! data, exactly like a feed message.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{chat::clip, core::Orchestrator};

/// The keys the `jira` secret-folder preset defines (see `admin::PRESETS`).
pub const URL_KEY: &str = "JIRA_URL";
pub const EMAIL_KEY: &str = "JIRA_EMAIL";
pub const TOKEN_KEY: &str = "JIRA_API_TOKEN";
/// Where the credential lives unless a project names another folder: one Atlassian account
/// normally covers every project, so only the key (and perhaps the board) differs per project.
pub const DEFAULT_FOLDER: &str = "jira";

const TIMEOUT: Duration = Duration::from_secs(20);
/// Descriptions and comments can be enormous; an agent needs the gist, not the novel.
const MAX_TEXT: usize = 6000;
const MAX_RESULTS: i64 = 50;
/// The most of one issue's answer read for its page: a description with tables runs to tens of
/// KiB, and nothing a person would read is near this.
const MAX_DOC_BYTES: usize = 2 * 1024 * 1024;
/// How many pages of 100 changes a ticket's status history reads at most: a ticket that has
/// changed a thousand times shows its first thousand changes.
const MAX_HISTORY_PAGES: usize = 10;

/// One change of a ticket's status (see [`Jira::status_history`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    pub at: chrono::DateTime<chrono::Utc>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Who moved it, as Jira names them.
    pub by: Option<String>,
}

/// The status changes in a list of Jira changelog entries (`histories`, or a changelog page's
/// `values`): each entry is one edit, by one person at one time, of any number of fields.
fn status_changes(entries: &Value) -> Vec<StatusChange> {
    let Some(entries) = entries.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries {
        // Jira writes `2026-12-01T09:12:30.123+0000`.
        let Some(at) = e["created"].as_str().and_then(|s| {
            chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z")
                .ok()
                .map(|t| t.with_timezone(&chrono::Utc))
        }) else {
            continue;
        };
        let by = e["author"]["displayName"].as_str().map(str::to_owned);
        for item in e["items"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            if item["field"] == "status" || item["fieldId"] == "status" {
                out.push(StatusChange {
                    at,
                    from: item["fromString"].as_str().map(str::to_owned),
                    to: item["toString"].as_str().map(str::to_owned),
                    by: by.clone(),
                });
            }
        }
    }
    out
}
/// What a cleaned document keeps at most (see [`adf_doc`]): deeper or longer is cut off, said so
/// with a `truncated` node.
const DOC_MAX_DEPTH: usize = 32;
const DOC_MAX_NODES: usize = 10_000;
const DOC_MAX_CHARS: usize = 100_000;

/// One project's Jira: where it is, who we are, which Jira project the project maps to, and the
/// board whose sprint counts as "my sprint" (when one was set).
pub struct Jira {
    base: String,
    email: String,
    token: String,
    key: String,
    board: Option<i64>,
    http: reqwest::Client,
}

/// The Jira of `project`, if the owner configured one. The credential comes from the project's
/// own folder when it names one, else from the fleet's shared [`DEFAULT_FOLDER`], so one token
/// serves every project and only the key and board differ.
pub async fn for_project(o: &Orchestrator, project: &str) -> Result<Jira> {
    let row: Option<(Option<String>, Option<String>, Option<i32>)> =
        sqlx::query_as("select jira_folder, jira_key, jira_board from projects where slug = $1")
            .bind(project)
            .fetch_optional(&o.db)
            .await?;
    let (folder, key, board) = row.with_context(|| format!("no project {project}"))?;
    let Some(key) = key else {
        bail!(
            "project {project} has no Jira key yet: the owner sets it (BIOINS, DAP, ...) on the project's page in the web UI"
        );
    };
    let folder = folder.unwrap_or_else(|| DEFAULT_FOLDER.to_owned());
    let missing = |what: &str| {
        format!(
            "the Jira folder {folder:?} of project {project} has no {what}; the owner sets it in the web UI"
        )
    };
    let base = o
        .secret(&folder, URL_KEY)
        .await?
        .with_context(|| missing(URL_KEY))?;
    let email = o
        .secret(&folder, EMAIL_KEY)
        .await?
        .with_context(|| missing(EMAIL_KEY))?;
    let token = o
        .secret(&folder, TOKEN_KEY)
        .await?
        .with_context(|| missing(TOKEN_KEY))?;
    Ok(Jira {
        base: base.trim().trim_end_matches('/').to_owned(),
        email,
        token,
        key: key.trim().to_uppercase(),
        board: board.map(i64::from),
        http: http()?,
    })
}

/// The Jira account a credential folder holds, for what belongs to the account rather than to one
/// project: who it is, the site's fields, a sprint. It has no project key, so it is never used
/// for an issue (every issue call checks the key).
pub async fn for_folder(o: &Orchestrator, folder: &str) -> Result<Jira> {
    let get = |k: &'static str| async move {
        o.secret(folder, k).await?.with_context(|| {
            format!("the Jira folder {folder:?} has no {k}; the owner sets it in the web UI")
        })
    };
    Ok(Jira {
        base: get(URL_KEY).await?.trim().trim_end_matches('/').to_owned(),
        email: get(EMAIL_KEY).await?,
        token: get(TOKEN_KEY).await?,
        key: String::new(),
        board: None,
        http: http()?,
    })
}

/// An HTTP client for Jira. Like every other client in the fleet, it installs the crypto
/// provider first (idempotent: the first caller wins and the rest are no-ops).
fn http() -> Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(reqwest::Client::builder().timeout(TIMEOUT).build()?)
}

/// Whether `key` is an issue of this project (`BIOINS-5702` for key `BIOINS`).
pub fn is_own_key(project_key: &str, issue: &str) -> bool {
    let issue = issue.trim().to_uppercase();
    match issue.split_once('-') {
        Some((k, n)) => {
            k == project_key.to_uppercase()
                && !n.is_empty()
                && n.chars().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

/// `project = KEY AND (<what the caller asked for>)`, so a search cannot wander into another
/// project's tracker. A trailing `ORDER BY` is split off and re-appended, because JQL does not
/// allow one inside parentheses. `to_ascii_uppercase` keeps byte offsets, which a full
/// `to_uppercase` would not for non-ASCII text in a search.
pub fn scoped_jql(project_key: &str, jql: &str) -> String {
    let jql = jql.trim().trim_end_matches(';').trim();
    let (predicate, order) = match jql.to_ascii_uppercase().rfind("ORDER BY") {
        Some(i) => (jql[..i].trim(), Some(jql[i..].trim())),
        None => (jql, None),
    };
    let mut out = if predicate.is_empty() {
        format!("project = {project_key}")
    } else {
        format!("project = {project_key} AND ({predicate})")
    };
    if let Some(order) = order.filter(|o| !o.is_empty()) {
        out.push(' ');
        out.push_str(order);
    }
    out
}

/// What "my sprint" means: one board's active sprint when there is one, else every active sprint
/// of the project. Jira's `openSprints()` also holds the sprints not started yet, so those are
/// taken out: a ticket of next sprint is not this sprint's work (and the roadmap would start it).
pub fn sprint_jql(sprint: Option<i64>) -> String {
    let which = match sprint {
        Some(id) => format!("sprint = {id}"),
        None => "sprint in openSprints() AND sprint not in futureSprints()".into(),
    };
    format!("{which} AND assignee = currentUser() ORDER BY status, priority DESC")
}

/// The transition whose name the caller meant, from what Jira offers for that issue.
pub fn transition_id(transitions: &Value, name: &str) -> Result<String> {
    let want = name.trim().to_lowercase();
    let list = transitions["transitions"]
        .as_array()
        .context("Jira returned no transitions")?;
    let named: Vec<String> = list
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    let found = list.iter().find(|t| {
        t["name"].as_str().map(str::to_lowercase).as_deref() == Some(want.as_str())
            || t["to"]["name"].as_str().map(str::to_lowercase).as_deref() == Some(want.as_str())
    });
    let id = found
        .and_then(|t| t["id"].as_str())
        .with_context(|| format!("{name:?} is not a transition this issue offers: {named:?}"))?;
    Ok(id.to_owned())
}

impl Jira {
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Enough of the account to tell which one it is, without handing out the value itself. The
    /// email is a secret-folder item like any other, so it never reaches an agent whole; the
    /// domain is what tells a wrong account from a wrong site anyway.
    fn masked(email: &str) -> String {
        match email.split_once('@') {
            Some((user, domain)) => format!(
                "{}…@{domain}",
                user.chars().take(2).collect::<String>().trim()
            ),
            None => "…".to_owned(),
        }
    }

    /// The site's host, for saying where a call went without repeating the whole URL.
    pub fn site(&self) -> &str {
        self.base
            .trim_start_matches("https://")
            .trim_start_matches("http://")
    }

    /// Where this project's Jira points, who the fleet is there, and whether that account can
    /// actually see the project. The answer to "why did it say 404": a wrong site, an account
    /// without access and a mistyped key all look alike from a single failed read.
    pub async fn whoami(&self) -> Result<Value> {
        let me = self.call(reqwest::Method::GET, "myself", None).await?;
        // A search the project scope makes safe: it either returns issues, or says why not.
        let visible = match self.search("", 1).await {
            Ok(v) => json!({"can_see_the_project": true, "read": v["read"].clone()}),
            Err(e) => json!({"can_see_the_project": false, "why": e.to_string()}),
        };
        Ok(json!({
            "site": self.site(),
            // Who the site says we are, by name, plus the configured address masked: the name
            // is Jira's own answer and identifies the account, the address is a vault value.
            "account": Self::masked(me["emailAddress"].as_str().unwrap_or(&self.email)),
            "account_name": me["displayName"].clone(),
            "project_key": self.key,
            "board": self.board,
            "project": visible,
        }))
    }

    /// Issues, comments and transitions go through **v2**: Cloud still serves it, and it reads
    /// and writes descriptions and comment bodies as plain strings instead of Atlassian
    /// Document Format trees, which is what an agent can actually read and write.
    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        self.call_at(method, &format!("rest/api/2/{path}"), body)
            .await
    }

    /// A call to an exact path under the site, for the endpoints that are not under v2.
    async fn call_at(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        self.request(method, path, body, None).await
    }

    /// [`Self::call_at`], reading at most `cap` bytes of the answer: for what can be as large as
    /// a ticket's whole document, which goes on to a page rather than into an agent's context.
    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        cap: Option<usize>,
    ) -> Result<Value> {
        let mut req = self
            .http
            .request(method, format!("{}/{path}", self.base))
            .basic_auth(&self.email, Some(&self.token))
            .header("Accept", "application/json");
        if let Some(body) = body {
            req = req.json(&body);
        }
        let mut res = req.send().await.context("Jira could not be reached")?;
        let status = res.status();
        let text = match cap {
            None => res.text().await.unwrap_or_default(),
            Some(max) => {
                let mut buf = Vec::new();
                while let Some(chunk) = res.chunk().await.context("Jira's answer broke off")? {
                    buf.extend_from_slice(&chunk);
                    ensure!(
                        buf.len() <= max,
                        "Jira's answer is larger than {} KiB",
                        max / 1024
                    );
                }
                String::from_utf8_lossy(&buf).into_owned()
            }
        };
        ensure!(
            status.is_success(),
            // Jira's own words, which say what is wrong far better than a status alone. No
            // credential is ever part of a response.
            //
            // For the three statuses that mean "not you": which site and which account, because
            // Jira's own answer to both a wrong site and an account without access is the same
            // 404 ("Issue does not exist or you do not have permission to see it"), and without
            // this the reader cannot tell a typo in the folder's URL from a missing permission.
            // The token never appears; the email is the owner's own, in the owner's own fleet.
            "Jira answered {}{}: {}",
            status.as_u16(),
            if matches!(status.as_u16(), 401 | 403 | 404) {
                format!(" (site {}, as {})", self.site(), Self::masked(&self.email))
            } else {
                String::new()
            },
            clip(text.trim(), 600)
        );
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&text).context("Jira sent something that is not JSON")
    }

    /// One issue, as an agent needs it: what it is, where it stands, and who has it.
    pub async fn issue(&self, key: &str) -> Result<Value> {
        self.check(key)?;
        let v = self
            .call(
                reqwest::Method::GET,
                &format!(
                    "issue/{key}?fields=summary,description,status,assignee,reporter,issuetype,priority,labels,parent,duedate,issuelinks,subtasks"
                ),
                None,
            )
            .await?;
        Ok(brief(&v))
    }

    /// One issue for the owner's page: [`Self::issue`]'s fields, with the description as Jira's
    /// own document (v3, Atlassian Document Format) cleaned into a small tree the page can lay
    /// out ([`adf_doc`]), and as plain text. Agents keep [`Self::issue`], whose v2 text is what
    /// they read and write. Cloud only: a server without v3 answers an error, and the caller
    /// falls back to [`Self::issue`].
    pub async fn issue_doc(&self, key: &str) -> Result<Value> {
        self.check(key)?;
        let v = self
            .request(
                reqwest::Method::GET,
                &format!(
                    "rest/api/3/issue/{key}?fields=summary,description,status,assignee,reporter,issuetype,priority,labels,parent,duedate"
                ),
                None,
                Some(MAX_DOC_BYTES),
            )
            .await?;
        let mut out = brief(&v);
        let d = &v["fields"]["description"];
        out["doc"] = Value::Null;
        // A document with nothing in it (an empty paragraph, a break) is no description.
        let text = if d.is_object() {
            adf_plain_text(d)
        } else {
            String::new()
        };
        if !text.trim().is_empty() {
            out["description"] = json!(clip(text.trim(), MAX_TEXT));
            out["doc"] = adf_doc(d).unwrap_or(Value::Null);
        }
        Ok(out)
    }

    /// A ticket's status changes, oldest first: when, from what, to what, and who moved it. For
    /// a task's history, which sets them beside what the fleet did, so the time a ticket spent
    /// waiting on someone shows next to the agent's own checks.
    ///
    /// Cloud's paged changelog (`issue/{key}/changelog`), read up to [`MAX_HISTORY_PAGES`] pages
    /// of 100; a Jira without it (Server, Data Center answer 404 there) gives the changelog the
    /// issue itself carries when expanded.
    pub async fn status_history(&self, key: &str) -> Result<Vec<StatusChange>> {
        self.check(key)?;
        // Each answer capped as a ticket's document is: a changelog entry carries the whole old
        // and new text of every field it changed, descriptions included.
        let get = |path: String| async move {
            self.request(
                reqwest::Method::GET,
                &format!("rest/api/2/{path}"),
                None,
                Some(MAX_DOC_BYTES),
            )
            .await
        };
        let mut out = Vec::new();
        let mut start = 0usize;
        let mut skipped = false;
        let mut pages = 0;
        while pages < MAX_HISTORY_PAGES {
            let page = match get(format!(
                "issue/{key}/changelog?startAt={start}&maxResults=100"
            ))
            .await
            {
                Ok(page) => page,
                Err(e) if pages == 0 && format!("{e:#}").starts_with("Jira answered 404") => {
                    let v = get(format!("issue/{key}?fields=status&expand=changelog")).await?;
                    out.extend(status_changes(&v["changelog"]["histories"]));
                    break;
                }
                Err(e) => return Err(e),
            };
            pages += 1;
            let total = page["total"].as_u64().unwrap_or(0) as usize;
            // A ticket changed more often than is read: keep this first page (how it began) and
            // read on from where the newest changes start, which say where it stands.
            let cap = MAX_HISTORY_PAGES * 100;
            if !skipped && start == 0 && total > cap {
                skipped = true;
                start = total - cap + 100;
                out.extend(status_changes(&page["values"]));
                continue;
            }
            let read = page["values"].as_array().map_or(0, Vec::len);
            out.extend(status_changes(&page["values"]));
            start += read;
            if read == 0 || page["isLast"].as_bool() == Some(true) || start >= total {
                break;
            }
        }
        out.sort_by_key(|c| c.at);
        out.dedup();
        Ok(out)
    }

    /// Whether an error of [`Self::issue_doc`] means this Jira has no document to give (no v3:
    /// Server, Data Center; or an answer too large or not JSON), so the text is worth reading
    /// instead. Not when Jira could not be reached or refused us: the text would fail the same
    /// way, after another wait.
    pub fn no_document(e: &anyhow::Error) -> bool {
        let m = format!("{e:#}");
        [
            "Jira answered 404",
            "Jira answered 405",
            "Jira answered 410",
        ]
        .iter()
        .any(|p| m.starts_with(p))
            || m.contains("larger than")
            || m.contains("not JSON")
    }

    /// The issues a JQL finds, scoped to this project.
    ///
    /// This one endpoint is **v3**, not v2: Cloud removed `/rest/api/{2,3}/search` outright
    /// (it answers 410 pointing at the migration), and `/rest/api/3/search/jql` is the
    /// replacement. Mixing versions is safe here because none of the fields asked for is rich
    /// text — the only fields that differ between v2 and v3 are ones like `description`, which
    /// a search never returns. Paging is by `nextPageToken` now, and the response carries no
    /// total, so what comes back says how many were read and whether more remain.
    pub async fn search(&self, jql: &str, limit: i64) -> Result<Value> {
        let jql = scoped_jql(&self.key, jql);
        let v = self
            .call_at(
                reqwest::Method::POST,
                "rest/api/3/search/jql",
                Some(json!({
                    "jql": jql,
                    "maxResults": limit.clamp(1, MAX_RESULTS),
                    "fields": ["summary", "status", "assignee", "issuetype", "priority", "duedate"],
                })),
            )
            .await?;
        let issues: Vec<Value> = v["issues"].as_array().cloned().unwrap_or_default();
        Ok(json!({
            "jql": jql,
            "read": issues.len(),
            "more": v["nextPageToken"].is_string(),
            "issues": issues.iter().map(brief).collect::<Vec<_>>(),
        }))
    }

    /// What is in the owner's current sprint for this project. With a board configured the
    /// active sprint of that board is used, which is what "my sprint" means when a project has
    /// more than one board running; without one, every open sprint of the project counts.
    pub async fn sprint(&self, limit: i64) -> Result<Value> {
        let jql = match self.active_sprint().await? {
            Some(id) => sprint_jql(Some(id)),
            None => sprint_jql(None),
        };
        self.search(&jql, limit).await
    }

    /// Who this account is on its site: the account id (what "assigned to me" means there), its
    /// name and its time zone.
    pub async fn myself(&self) -> Result<JiraUser> {
        let v = self
            .call_at(reqwest::Method::GET, "rest/api/3/myself", None)
            .await?;
        user_of(&v).context("Jira did not say who this account is")
    }

    /// The site's sprint field and rank field. Their ids differ from site to site
    /// (`customfield_10020` on one, something else on another), so they are looked up by what
    /// they are, preferring the field named "Sprint" when a site has more than one.
    pub async fn discover_fields(&self) -> Result<(Option<String>, Option<String>)> {
        let v = self
            .call_at(reqwest::Method::GET, "rest/api/3/field", None)
            .await?;
        Ok(fields_of(&v))
    }

    /// One sprint, from the agile API: its state and dates may change without any of its
    /// issues changing (a sprint starting), so open sprints are asked about themselves.
    pub async fn sprint_info(&self, id: i64) -> Result<SprintInfo> {
        let v = self
            .call_at(
                reqwest::Method::GET,
                &format!("rest/agile/1.0/sprint/{id}"),
                None,
            )
            .await?;
        sprint_of(&v).context("Jira sent a sprint without an id")
    }

    /// The issues of this project for the local copy (`jira_sync`), as `read` says, at most `cap`
    /// of them, and whether that was all of them: `false` whenever Jira still had a page to give
    /// (a read stopped short is never taken for a complete one). Only this project's own tickets
    /// are kept, whatever came back.
    pub async fn mirror_issues(
        &self,
        read: MirrorRead,
        sprint_field: Option<&str>,
        rank_field: Option<&str>,
        cap: usize,
    ) -> Result<(Vec<MirrorIssue>, bool)> {
        let jql = scoped_jql(&self.key, &mirror_jql(read, sprint_field.is_some()));
        let mut fields: Vec<&str> = vec![
            "summary",
            "status",
            "issuetype",
            "priority",
            "labels",
            "parent",
            "assignee",
            "reporter",
            "created",
            "updated",
        ];
        fields.extend(sprint_field);
        fields.extend(rank_field);
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        // Bounded by what was kept, and by a page count no honest read reaches (Jira may hand out
        // fewer than asked per page), so a token that never ends cannot hold the sync for ever.
        for _ in 0..MIRROR_MAX_PAGES {
            let mut body = json!({"jql": jql, "maxResults": MIRROR_PAGE, "fields": fields});
            if let Some(tok) = &page {
                body["nextPageToken"] = json!(tok);
            }
            let v = self
                .call_at(reqwest::Method::POST, "rest/api/3/search/jql", Some(body))
                .await?;
            for i in v["issues"].as_array().into_iter().flatten() {
                if let Some(m) = mirror_of(i, sprint_field, rank_field)
                    && is_own_key(&self.key, &m.key)
                {
                    out.push(m);
                }
            }
            page = v["nextPageToken"].as_str().map(str::to_owned);
            if page.is_none() || out.len() >= cap {
                break;
            }
        }
        let complete = page.is_none() && out.len() <= cap;
        out.truncate(cap);
        Ok((out, complete))
    }

    /// Who commented on an issue lately: the authors only, never what they wrote.
    pub async fn comment_authors(&self, key: &str, n: i64) -> Result<Vec<JiraUser>> {
        self.check(key)?;
        let v = self
            .call_at(
                reqwest::Method::GET,
                &format!(
                    "rest/api/3/issue/{key}/comment?maxResults={}&orderBy=-created",
                    n.clamp(1, 50)
                ),
                None,
            )
            .await?;
        Ok(v["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| user_of(&c["author"]))
            .collect())
    }

    /// Where a person reads an issue.
    pub fn browse_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.base)
    }

    /// The id of the active sprint of this project's board, if a board was configured.
    async fn active_sprint(&self) -> Result<Option<i64>> {
        let Some(board) = self.board else {
            return Ok(None);
        };
        // The agile API is a different base path from the issue API.
        let url = format!(
            "{}/rest/agile/1.0/board/{board}/sprint?state=active",
            self.base
        );
        let res = self
            .http
            .get(url)
            .basic_auth(&self.email, Some(&self.token))
            .header("Accept", "application/json")
            .send()
            .await
            .context("Jira could not be reached")?;
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        ensure!(
            status.is_success(),
            "Jira answered {} for board {board}: {}",
            status.as_u16(),
            clip(text.trim(), 300)
        );
        let v: Value =
            serde_json::from_str(&text).context("Jira sent something that is not JSON")?;
        Ok(v["values"]
            .as_array()
            .and_then(|s| s.first())
            .and_then(|s| s["id"].as_i64()))
    }

    pub async fn comment(&self, key: &str, body: &str) -> Result<Value> {
        self.check(key)?;
        ensure!(!body.trim().is_empty(), "the comment is empty");
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("issue/{key}/comment"),
                Some(json!({"body": clip(body, MAX_TEXT)})),
            )
            .await?;
        Ok(json!({"issue": key, "comment": v["id"]}))
    }

    /// Moves an issue by the name of the transition (or of the status it leads to), so a caller
    /// can say "In Review" instead of looking up Jira's numeric id.
    pub async fn transition(&self, key: &str, name: &str) -> Result<Value> {
        self.check(key)?;
        let offered = self
            .call(
                reqwest::Method::GET,
                &format!("issue/{key}/transitions"),
                None,
            )
            .await?;
        let id = transition_id(&offered, name)?;
        self.call(
            reqwest::Method::POST,
            &format!("issue/{key}/transitions"),
            Some(json!({"transition": {"id": id}})),
        )
        .await?;
        Ok(json!({"issue": key, "moved_to": name}))
    }

    /// Moves an issue by the first of `names` its workflow offers (a transition or the status it
    /// leads to), since workflows name the same step differently ("In Review", "Code Review").
    /// Returns the name used.
    pub async fn transition_any(&self, key: &str, names: &[&str]) -> Result<String> {
        self.check(key)?;
        let offered = self
            .call(
                reqwest::Method::GET,
                &format!("issue/{key}/transitions"),
                None,
            )
            .await?;
        let (name, id) = names
            .iter()
            .find_map(|n| transition_id(&offered, n).ok().map(|id| (*n, id)))
            .with_context(|| {
                let named: Vec<&str> = offered["transitions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["name"].as_str())
                    .collect();
                format!("{key}'s workflow offers none of {names:?} now (it offers {named:?})")
            })?;
        self.call(
            reqwest::Method::POST,
            &format!("issue/{key}/transitions"),
            Some(json!({"transition": {"id": id}})),
        )
        .await?;
        Ok(name.to_owned())
    }

    /// A new issue in this project. Only ever run once the owner has approved it (see `admin`).
    pub async fn create(
        &self,
        summary: &str,
        description: &str,
        issue_type: &str,
        parent: Option<&str>,
    ) -> Result<Value> {
        ensure!(!summary.trim().is_empty(), "the summary is empty");
        let mut fields = json!({
            "project": {"key": self.key},
            "summary": clip(summary.trim(), 250),
            "description": clip(description, MAX_TEXT),
            "issuetype": {"name": issue_type},
        });
        if let Some(parent) = parent {
            self.check(parent)?;
            fields["parent"] = json!({"key": parent.to_uppercase()});
        }
        let v = self
            .call(
                reqwest::Method::POST,
                "issue",
                Some(json!({"fields": fields})),
            )
            .await?;
        Ok(
            json!({"created": v["key"], "url": format!("{}/browse/{}", self.base, v["key"].as_str().unwrap_or_default())}),
        )
    }

    /// Changes fields of an existing issue. Only ever run once the owner has approved it.
    pub async fn update(
        &self,
        key: &str,
        summary: Option<&str>,
        description: Option<&str>,
    ) -> Result<Value> {
        self.check(key)?;
        let mut fields = serde_json::Map::new();
        if let Some(s) = summary {
            fields.insert("summary".into(), json!(clip(s.trim(), 250)));
        }
        if let Some(d) = description {
            fields.insert("description".into(), json!(clip(d, MAX_TEXT)));
        }
        ensure!(!fields.is_empty(), "nothing to change");
        self.call(
            reqwest::Method::PUT,
            &format!("issue/{key}"),
            Some(json!({"fields": Value::Object(fields)})),
        )
        .await?;
        Ok(json!({"issue": key, "updated": true}))
    }

    /// Refuses an issue key of another project's tracker, before any request is made.
    pub(crate) fn check(&self, issue: &str) -> Result<()> {
        ensure!(
            is_own_key(&self.key, issue),
            "{issue} is not an issue of this project's Jira ({}-…)",
            self.key
        );
        Ok(())
    }
}

/// Issues per page of the local copy's reads.
const MIRROR_PAGE: usize = 100;
/// The most pages one read asks for.
const MIRROR_MAX_PAGES: usize = 200;

/// What one read of the local copy asks Jira for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorRead {
    /// Everything updated in the last minutes, whatever its state: a ticket that closed comes
    /// back closed.
    Recent(i64),
    /// Every ticket of an open sprint (active or future), done or not: the part of a full read
    /// that a cap never cuts first, so the sprints the owner works from are whole.
    OpenSprints,
    /// Every ticket still open outside the open sprints, the most recently updated first: the
    /// rest of a full read, which a cap cuts at the stalest end.
    Backlog,
}

/// The JQL of a read. A site without sprints (no sprint field) has no open sprints to ask about.
pub fn mirror_jql(read: MirrorRead, has_sprints: bool) -> String {
    match (read, has_sprints) {
        (MirrorRead::Recent(m), _) => format!("updated >= -{}m ORDER BY updated DESC", m.max(1)),
        (MirrorRead::OpenSprints, _) => "sprint in openSprints() ORDER BY Rank".into(),
        (MirrorRead::Backlog, true) => "statusCategory != Done AND (sprint is EMPTY OR sprint not in openSprints()) ORDER BY updated DESC".into(),
        (MirrorRead::Backlog, false) => "statusCategory != Done ORDER BY updated DESC".into(),
    }
}

/// Someone on a Jira site, as the local copy keeps them. Their name is theirs to choose: shown as
/// text, framed as data wherever an agent reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct JiraUser {
    pub account_id: String,
    pub display_name: String,
    pub time_zone: Option<String>,
    pub avatar_url: Option<String>,
}

fn user_of(v: &Value) -> Option<JiraUser> {
    Some(JiraUser {
        account_id: v["accountId"].as_str()?.to_owned(),
        display_name: v["displayName"].as_str().unwrap_or("").to_owned(),
        time_zone: v["timeZone"].as_str().map(str::to_owned),
        avatar_url: v["avatarUrls"]["48x48"].as_str().map(str::to_owned),
    })
}

/// A sprint: `active`, `future` or `closed`, with its board and dates when it has them.
#[derive(Debug, Clone, PartialEq)]
pub struct SprintInfo {
    pub id: i64,
    pub name: String,
    pub state: String,
    pub board_id: Option<i64>,
    pub goal: Option<String>,
    pub starts_at: Option<chrono::DateTime<chrono::Utc>>,
    pub ends_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn date(v: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = v.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .or_else(|| chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.3f%z").ok())
        .map(|d| d.with_timezone(&chrono::Utc))
}

fn sprint_of(v: &Value) -> Option<SprintInfo> {
    Some(SprintInfo {
        id: v["id"].as_i64()?,
        name: v["name"].as_str().unwrap_or("").to_owned(),
        state: v["state"].as_str().unwrap_or("").to_lowercase(),
        board_id: v["boardId"].as_i64().or(v["originBoardId"].as_i64()),
        goal: v["goal"]
            .as_str()
            .filter(|g| !g.is_empty())
            .map(str::to_owned),
        starts_at: date(&v["startDate"]),
        ends_at: date(&v["endDate"]),
    })
}

/// The sprint an issue is in now: an active one before a future one (the soonest), else none,
/// which means the backlog. Closed sprints are history.
pub fn pick_open_sprint(sprints: &[SprintInfo]) -> Option<&SprintInfo> {
    sprints.iter().find(|s| s.state == "active").or_else(|| {
        sprints
            .iter()
            .filter(|s| s.state == "future")
            .min_by_key(|s| (s.starts_at.is_none(), s.starts_at, s.id))
    })
}

/// The sprint and rank fields among a site's fields.
fn fields_of(v: &Value) -> (Option<String>, Option<String>) {
    let all = v.as_array().cloned().unwrap_or_default();
    let of = |custom: &str| -> Vec<&Value> {
        all.iter()
            .filter(|f| f["schema"]["custom"].as_str() == Some(custom))
            .collect()
    };
    let sprints = of("com.pyxis.greenhopper.jira:gh-sprint");
    let sprint = sprints
        .iter()
        .find(|f| f["name"].as_str() == Some("Sprint"))
        .or(sprints.first())
        .and_then(|f| f["id"].as_str().map(str::to_owned));
    let rank = of("com.pyxis.greenhopper.jira:gh-lexo-rank")
        .first()
        .and_then(|f| f["id"].as_str().map(str::to_owned));
    (sprint, rank)
}

/// An issue as the local copy keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct MirrorIssue {
    pub key: String,
    pub id: Option<String>,
    pub summary: String,
    pub status: Option<String>,
    pub status_category: Option<String>,
    pub issue_type: Option<String>,
    pub priority: Option<String>,
    pub labels: Vec<String>,
    pub parent: Option<String>,
    pub assignee: Option<JiraUser>,
    pub reporter: Option<JiraUser>,
    /// Every sprint it has been in that Jira names, and the open one it is in now.
    pub sprints: Vec<SprintInfo>,
    pub sprint: Option<SprintInfo>,
    pub rank: Option<String>,
    pub created: Option<chrono::DateTime<chrono::Utc>>,
    pub updated: Option<chrono::DateTime<chrono::Utc>>,
}

fn mirror_of(
    i: &Value,
    sprint_field: Option<&str>,
    rank_field: Option<&str>,
) -> Option<MirrorIssue> {
    let f = &i["fields"];
    let key = i["key"].as_str()?.to_owned();
    let sprints: Vec<SprintInfo> = sprint_field
        .and_then(|sf| f[sf].as_array())
        .into_iter()
        .flatten()
        .filter_map(sprint_of)
        .collect();
    let sprint = pick_open_sprint(&sprints).cloned();
    Some(MirrorIssue {
        summary: clip(f["summary"].as_str().unwrap_or(&key), 500),
        key,
        id: i["id"].as_str().map(str::to_owned),
        status: f["status"]["name"].as_str().map(str::to_owned),
        status_category: f["status"]["statusCategory"]["key"]
            .as_str()
            .map(str::to_owned),
        issue_type: f["issuetype"]["name"].as_str().map(str::to_owned),
        priority: f["priority"]["name"].as_str().map(str::to_owned),
        labels: f["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect(),
        parent: f["parent"]["key"].as_str().map(str::to_owned),
        assignee: user_of(&f["assignee"]),
        reporter: user_of(&f["reporter"]),
        sprints,
        sprint,
        rank: rank_field.and_then(|r| f[r].as_str()).map(str::to_owned),
        created: date(&f["created"]),
        updated: date(&f["updated"]),
    })
}

/// The fields of an issue worth an agent's tokens, with its text clipped.
fn brief(v: &Value) -> Value {
    let f = &v["fields"];
    let mut out = json!({
        "key": v["key"],
        "summary": f["summary"],
        "status": f["status"]["name"],
        "type": f["issuetype"]["name"],
        "assignee": f["assignee"]["displayName"],
        "reporter": f["reporter"]["displayName"],
        "priority": f["priority"]["name"],
        "due": f["duedate"],
    });
    if let Some(d) = f["description"].as_str().filter(|d| !d.trim().is_empty()) {
        out["description"] = json!(clip(d, MAX_TEXT));
    }
    if let Some(p) = f["parent"]["key"].as_str() {
        out["parent"] = json!(p);
    }
    if let Some(labels) = f["labels"].as_array().filter(|l| !l.is_empty()) {
        out["labels"] = json!(labels);
    }
    let links = links_of(v);
    if !links.is_empty() {
        out["links"] = json!(
            links
                .iter()
                .map(|(how, key, summary)| json!({"how": how, "key": key, "summary": summary}))
                .collect::<Vec<_>>()
        );
    }
    if let Some(subs) = f["subtasks"].as_array().filter(|s| !s.is_empty()) {
        out["subtasks"] = json!(
            subs.iter()
                .map(|s| json!({"key": s["key"], "summary": s["fields"]["summary"], "status": s["fields"]["status"]["name"]}))
                .collect::<Vec<_>>()
        );
    }
    out
}

/// An issue's links to other issues, each as how this one relates to the other ("blocks", "is
/// blocked by", "relates to": the link type's own words for that direction), the other's key and
/// its summary. What a feature owner reads a feature's shape from.
///
/// The other issue sits under `outwardIssue` when this issue reads with the type's outward words
/// ("this issue blocks it"), and under `inwardIssue` when it reads with the inward ones ("this
/// issue is blocked by it"). Jira's own JQL reads them so: `linkedIssues(BIOINS-6236, "is blocked
/// by")` is the issue BIOINS-6236 carries under `inwardIssue`. So the names say which end of the
/// link an issue is, never which words describe it: the issue under `inwardIssue` is the one that
/// blocks. Creating a link (`POST /issueLink`) uses the names the same way, `{inwardIssue: A,
/// outwardIssue: B}` being "A blocks B". Taking `outwardIssue` for the issue the outward words
/// describe stores links backwards, and a reader with the same mistake hides it by showing them as
/// meant.
pub fn links_of(v: &Value) -> Vec<(String, String, String)> {
    v["fields"]["issuelinks"]
        .as_array()
        .map(|links| {
            links
                .iter()
                .filter_map(|l| {
                    let (how, other) = if l["outwardIssue"].is_object() {
                        (&l["type"]["outward"], &l["outwardIssue"])
                    } else {
                        (&l["type"]["inward"], &l["inwardIssue"])
                    };
                    Some((
                        how.as_str().unwrap_or("relates to").to_owned(),
                        other["key"].as_str()?.to_owned(),
                        clip(other["fields"]["summary"].as_str().unwrap_or_default(), 200),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A link a page may open: http or https, parsed, at most 2000 characters. Anything else
/// (`javascript:`, `data:`, a relative path) is not a link.
fn safe_href(s: &str) -> Option<String> {
    let u = reqwest::Url::parse(s.trim()).ok()?;
    let href = u.as_str();
    (matches!(u.scheme(), "http" | "https") && href.len() <= 2000).then(|| href.to_owned())
}

/// A Jira description (Atlassian Document Format) cleaned into the small tree the roadmap page
/// lays out: only the node types and attributes listed here survive, every link is http(s), and
/// it is bounded ([`DOC_MAX_DEPTH`], [`DOC_MAX_NODES`], [`DOC_MAX_CHARS`]; past them a
/// `truncated` node ends it). A node this does not know keeps its text and its children, so
/// nothing a ticket says is lost, only its unknown dressing. The page checks the same list
/// again and builds elements, never markup, from it: this is Jira's text, shown as text.
pub fn adf_doc(v: &Value) -> Option<Value> {
    if v["type"] != "doc" {
        return None;
    }
    let mut c = DocCleaner::default();
    let mut content = c.children(v, 0);
    if c.cut {
        content.push(json!({"type": "truncated"}));
    }
    Some(json!({"type": "doc", "content": content}))
}

#[derive(Default)]
struct DocCleaner {
    nodes: usize,
    chars: usize,
    cut: bool,
}

impl DocCleaner {
    fn children(&mut self, v: &Value, depth: usize) -> Vec<Value> {
        let mut out = Vec::new();
        for n in v["content"].as_array().into_iter().flatten() {
            if self.cut {
                break;
            }
            out.extend(self.node(n, depth + 1));
        }
        out
    }

    /// `t`, counted against [`DOC_MAX_CHARS`] and cut to what is left of it. Every string the
    /// tree carries comes through here, labels and titles as much as text.
    fn take(&mut self, t: &str) -> String {
        let left = DOC_MAX_CHARS.saturating_sub(self.chars);
        let n = t.chars().count();
        self.chars += n.min(left);
        if n > left {
            self.cut = true;
            t.chars().take(left).collect()
        } else {
            t.to_owned()
        }
    }

    fn text(&mut self, t: &str, marks: Vec<Value>) -> Vec<Value> {
        let t = self.take(t);
        if t.is_empty() {
            return vec![];
        }
        let mut node = json!({"type": "text", "text": t});
        if !marks.is_empty() {
            node["marks"] = json!(marks);
        }
        vec![node]
    }

    fn link(&mut self, url: &str) -> Vec<Value> {
        match safe_href(url) {
            Some(href) => self.text(url, vec![json!({"type": "link", "href": href})]),
            None => self.text(url, vec![]),
        }
    }

    fn node(&mut self, n: &Value, depth: usize) -> Vec<Value> {
        self.nodes += 1;
        if self.nodes > DOC_MAX_NODES || self.chars >= DOC_MAX_CHARS {
            self.cut = true;
            return vec![];
        }
        let ty = n["type"].as_str().unwrap_or("");
        let a = &n["attrs"];
        // Too deep to lay out: what it says, as one run of text.
        if depth > DOC_MAX_DEPTH {
            let t = adf_plain_text(n);
            return self.text(t.trim(), vec![]);
        }
        let block = |this: &mut Self, ty: &str, extra: Value| {
            let content = this.children(n, depth);
            let mut out = json!({"type": ty, "content": content});
            if let (Some(o), Value::Object(e)) = (out.as_object_mut(), extra) {
                o.extend(e);
            }
            vec![out]
        };
        match ty {
            "text" => {
                let marks = n["marks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| match m["type"].as_str()? {
                        k @ ("strong" | "em" | "code" | "strike" | "underline") => {
                            Some(json!({"type": k}))
                        }
                        "link" => safe_href(m["attrs"]["href"].as_str()?)
                            .map(|href| json!({"type": "link", "href": href})),
                        _ => None,
                    })
                    .collect();
                self.text(n["text"].as_str().unwrap_or(""), marks)
            }
            "paragraph" | "bulletList" | "listItem" | "blockquote" | "table" | "tableRow"
            | "taskList" => block(self, ty, json!({})),
            // A merged cell keeps its span, so the cells after it stay in their columns.
            "tableHeader" | "tableCell" => {
                let span = |k: &str| a[k].as_u64().unwrap_or(1).clamp(1, 100);
                block(
                    self,
                    ty,
                    json!({"colspan": span("colspan"), "rowspan": span("rowspan")}),
                )
            }
            "decisionList" => block(self, "bulletList", json!({})),
            "decisionItem" => block(self, "listItem", json!({})),
            "heading" => {
                let level = a["level"].as_u64().unwrap_or(3).clamp(1, 6);
                block(self, "heading", json!({"level": level}))
            }
            "orderedList" => {
                let order = a["order"].as_u64().unwrap_or(1).clamp(1, 1_000_000);
                block(self, "orderedList", json!({"order": order}))
            }
            "codeBlock" => {
                let language = a["language"]
                    .as_str()
                    .filter(|l| {
                        l.len() <= 20
                            && l.chars()
                                .all(|c| c.is_ascii_alphanumeric() || "+#-".contains(c))
                    })
                    .unwrap_or("");
                block(self, "codeBlock", json!({"language": language}))
            }
            "panel" => {
                let kind = a["panelType"]
                    .as_str()
                    .filter(|k| ["info", "note", "tip", "warning", "error", "success"].contains(k))
                    .unwrap_or("info");
                block(self, "panel", json!({"panelType": kind}))
            }
            "expand" | "nestedExpand" => {
                let title = self.take(&clip(a["title"].as_str().unwrap_or(""), 200));
                block(self, "expand", json!({"title": title}))
            }
            "taskItem" => block(self, "taskItem", json!({"done": a["state"] == "DONE"})),
            "hardBreak" => vec![json!({"type": "hardBreak"})],
            "rule" => vec![json!({"type": "rule"})],
            "mention" => {
                let name = a["text"].as_str().unwrap_or("").trim_start_matches('@');
                let name = if name.is_empty() { "someone" } else { name };
                self.text(&format!("@{name}"), vec![])
            }
            "emoji" => {
                let t = a["text"].as_str().or(a["shortName"].as_str()).unwrap_or("");
                self.text(t, vec![])
            }
            "inlineCard" => self.link(a["url"].as_str().unwrap_or("")),
            "blockCard" | "embedCard" => {
                let content = self.link(a["url"].as_str().unwrap_or(""));
                vec![json!({"type": "paragraph", "content": content})]
            }
            "status" => {
                let color = a["color"]
                    .as_str()
                    .filter(|c| ["neutral", "purple", "blue", "red", "yellow", "green"].contains(c))
                    .unwrap_or("neutral");
                let text = self.take(&clip(a["text"].as_str().unwrap_or(""), 60));
                vec![json!({"type": "status", "text": text, "color": color})]
            }
            "date" => match a["timestamp"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| a["timestamp"].as_i64().map(|t| t.to_string()))
                .filter(|t| !t.is_empty() && t.len() <= 16 && t.bytes().all(|b| b.is_ascii_digit()))
            {
                Some(ts) => vec![json!({"type": "date", "timestamp": ts})],
                None => vec![],
            },
            // An attachment needs Jira's login to show: a label in its place.
            "media" | "mediaInline" => {
                let label = self.take(&clip(
                    a["alt"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Attachment"),
                    200,
                ));
                vec![json!({"type": "media", "label": label})]
            }
            // Anything else (media groups, extensions, layouts, what Jira adds next): its text
            // and its children, in its place.
            _ => match n["text"].as_str() {
                Some(t) => self.text(t, vec![]),
                None => self.children(n, depth),
            },
        }
    }
}

/// What a Jira document says, as plain text: one line per paragraph, heading or list item.
pub fn adf_plain_text(v: &Value) -> String {
    fn walk(v: &Value, out: &mut String, depth: usize) {
        // Whatever built the value, a document deeper than any editor makes stops here rather
        // than at the end of the stack.
        if depth > 4 * DOC_MAX_DEPTH {
            return;
        }
        let a = &v["attrs"];
        match v["type"].as_str().unwrap_or("") {
            "text" => out.push_str(v["text"].as_str().unwrap_or("")),
            "hardBreak" => out.push('\n'),
            "mention" => {
                out.push('@');
                out.push_str(a["text"].as_str().unwrap_or("").trim_start_matches('@'));
            }
            "emoji" => out.push_str(a["text"].as_str().or(a["shortName"].as_str()).unwrap_or("")),
            "inlineCard" | "blockCard" | "embedCard" => {
                out.push_str(a["url"].as_str().unwrap_or(""))
            }
            "status" => out.push_str(a["text"].as_str().unwrap_or("")),
            "media" | "mediaInline" => out.push_str("[attachment]"),
            // A table row on one line, its cells apart.
            "tableRow" => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                let cells: Vec<String> = v["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| {
                        let mut cell = String::new();
                        walk(c, &mut cell, depth + 1);
                        cell.split_whitespace().collect::<Vec<_>>().join(" ")
                    })
                    .collect();
                out.push_str(&cells.join(" | "));
                out.push('\n');
            }
            ty => {
                let block = matches!(
                    ty,
                    "paragraph"
                        | "heading"
                        | "listItem"
                        | "taskItem"
                        | "codeBlock"
                        | "rule"
                        | "blockquote"
                        | "panel"
                        | "decisionItem"
                );
                if block && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                for c in v["content"].as_array().into_iter().flatten() {
                    walk(c, out, depth + 1);
                }
                if block && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
    }
    let mut out = String::new();
    walk(v, &mut out, 0);
    out
}

#[cfg(test)]
impl Jira {
    /// A client pointed at a stand-in Jira, so the request and response shapes are tested
    /// without a database or the real Atlassian.
    fn for_test(base: &str, key: &str, board: Option<i64>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            email: "me@x.test".into(),
            token: "tok".into(),
            key: key.to_owned(),
            board,
            http: http().unwrap(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
    };

    /// What `basic_auth` puts on every request. No credential is logged anywhere else.
    fn basic() -> String {
        format!("Basic {}", data_encoding::BASE64.encode(b"me@x.test:tok"))
    }

    #[tokio::test]
    async fn an_issue_is_read_with_the_credential_and_trimmed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-5702"))
            .and(header("authorization", basic().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "key": "BIOINS-5702",
                "fields": {
                    "summary": "File ownership not enforced",
                    "description": "A user can reach another user's files.",
                    "status": {"name": "To Do"},
                    "issuetype": {"name": "Bug"},
                    "assignee": {"displayName": "Bohdan"},
                    "reporter": {"displayName": "Liana"},
                    "priority": {"name": "High"},
                    "parent": {"key": "BIOINS-5753"},
                    "labels": ["security"],
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        let out = j.issue("BIOINS-5702").await.unwrap();
        assert_eq!(out["status"], "To Do");
        assert_eq!(out["parent"], "BIOINS-5753");
        assert!(
            out["description"]
                .as_str()
                .unwrap()
                .contains("another user's files")
        );
        // Another project's tracker is refused before any request is made.
        assert!(j.issue("DAP-80").await.is_err());
    }

    /// A link as Jira's `issuelinks` carries it: the type with both directions' words, and the
    /// other issue under `side` ("outwardIssue" or "inwardIssue") with its summary and status.
    fn link(name: &str, inward: &str, outward: &str, side: &str, key: &str) -> Value {
        json!({
            "id": "10001",
            "type": {"id": "10000", "name": name, "inward": inward, "outward": outward},
            side: {"id": "20001", "key": key, "fields": {
                "summary": format!("{key} summary"),
                "status": {"name": "To Do"},
                "issuetype": {"name": "Story"},
            }},
        })
    }

    fn blocks(side: &str, key: &str) -> Value {
        link("Blocks", "is blocked by", "blocks", side, key)
    }

    fn split(side: &str, key: &str) -> Value {
        link("Work item split", "split from", "split to", side, key)
    }

    fn relates(side: &str, key: &str) -> Value {
        link("Relates", "relates to", "relates to", side, key)
    }

    /// `links_of` as (how, key) pairs, summaries left out.
    fn hows(links: Value) -> Vec<(String, String)> {
        links_of(&json!({"fields": {"issuelinks": links}}))
            .into_iter()
            .map(|(how, key, _)| (how, key))
            .collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(h, k)| (h.to_string(), k.to_string()))
            .collect()
    }

    #[test]
    fn a_link_reads_in_the_direction_its_other_issue_sits_under() {
        // Blocks, both ways: the other issue under `outwardIssue` is the one this issue blocks.
        assert_eq!(
            hows(json!([
                blocks("outwardIssue", "BIOINS-1"),
                blocks("inwardIssue", "BIOINS-2")
            ])),
            pairs(&[("blocks", "BIOINS-1"), ("is blocked by", "BIOINS-2")])
        );
        // A split, both ways.
        assert_eq!(
            hows(json!([
                split("outwardIssue", "BIOINS-3"),
                split("inwardIssue", "BIOINS-4")
            ])),
            pairs(&[("split to", "BIOINS-3"), ("split from", "BIOINS-4")])
        );
        // Relates has the same words both ways.
        assert_eq!(
            hows(json!([
                relates("outwardIssue", "BIOINS-5"),
                relates("inwardIssue", "BIOINS-6")
            ])),
            pairs(&[("relates to", "BIOINS-5"), ("relates to", "BIOINS-6")])
        );
        // A link with neither side, or an other issue without a key, is left out; one whose type
        // has no words reads as related.
        assert_eq!(
            hows(json!([
                {"type": {"name": "Blocks", "inward": "is blocked by", "outward": "blocks"}},
                {"type": {"name": "Blocks"}, "inwardIssue": {"fields": {"summary": "no key"}}},
                {"type": {"name": "Odd"}, "outwardIssue": {"key": "BIOINS-7"}},
            ])),
            pairs(&[("relates to", "BIOINS-7")])
        );
        assert!(hows(Value::Null).is_empty());
    }

    /// Links read as Jira itself reads them, even when they were created backwards: the fleet
    /// shows what Jira holds, and an issue's direction never depends on what was meant. The
    /// fixtures rebuild BIOINS links (keys, types and sides) as Jira returns them, and the
    /// expected words are Jira's own answer for them: `linkedIssues(BIOINS-6236, "is blocked
    /// by")` is 6237 and 6240, and `linkedIssues(BIOINS-6248, "split from")` is every child.
    #[test]
    fn the_bioins_6236_and_6248_links_read_as_jira_reads_them() {
        assert_eq!(
            hows(json!([
                blocks("inwardIssue", "BIOINS-6237"),
                blocks("inwardIssue", "BIOINS-6240"),
                split("outwardIssue", "BIOINS-6248"),
                relates("inwardIssue", "BIOINS-4052"),
            ])),
            pairs(&[
                ("is blocked by", "BIOINS-6237"),
                ("is blocked by", "BIOINS-6240"),
                ("split to", "BIOINS-6248"),
                ("relates to", "BIOINS-4052"),
            ])
        );
        // BIOINS-6248, the other end of every split link, is split from each child. (BIOINS-6237,
        // the other end of the first blocks link, is the `jira issue` test below.)
        let children: Vec<String> = (6236..=6247).map(|n| format!("BIOINS-{n}")).collect();
        let shown = hows(Value::Array(
            children.iter().map(|k| split("inwardIssue", k)).collect(),
        ));
        assert_eq!(shown.len(), children.len());
        for ((how, key), child) in shown.iter().zip(&children) {
            assert_eq!((how.as_str(), key), ("split from", child));
        }
    }

    /// What `jira issue` hands an agent: the links, in the issue's own direction, with the other
    /// issue's summary. BIOINS-6237 is the other end of BIOINS-6236's first link above, so it
    /// blocks 6236. The request must ask for `issuelinks`, or Jira leaves them out and a feature
    /// owner's candidates lose every link.
    #[tokio::test]
    async fn an_issue_carries_its_links_in_its_own_direction() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-6237"))
            .and(query_param(
                "fields",
                "summary,description,status,assignee,reporter,issuetype,priority,labels,parent,duedate,issuelinks,subtasks",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "key": "BIOINS-6237",
                "fields": {
                    "summary": "Claim intake",
                    "status": {"name": "To Do"},
                    "issuetype": {"name": "Story"},
                    "issuelinks": [
                        blocks("outwardIssue", "BIOINS-6236"),
                        blocks("inwardIssue", "BIOINS-6239"),
                        split("outwardIssue", "BIOINS-6248"),
                    ],
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        let out = j.issue("BIOINS-6237").await.unwrap();
        assert_eq!(
            out["links"],
            json!([
                {"how": "blocks", "key": "BIOINS-6236", "summary": "BIOINS-6236 summary"},
                {"how": "is blocked by", "key": "BIOINS-6239", "summary": "BIOINS-6239 summary"},
                {"how": "split to", "key": "BIOINS-6248", "summary": "BIOINS-6248 summary"},
            ])
        );
    }

    #[tokio::test]
    async fn a_tickets_status_history_is_read_page_by_page_or_from_the_issue() {
        let entry = |at: &str, by: &str, items: Value| json!({"created": at, "author": {"displayName": by}, "items": items});
        let server = MockServer::start().await;
        // Cloud: the paged changelog. Only status changes count; other fields edited at the same
        // time are left out.
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-5702/changelog"))
            .and(query_param("startAt", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "total": 3, "isLast": false, "values": [
                    entry("2026-12-01T05:00:20.000+0000", "Bohdan", json!([
                        {"field": "status", "fromString": "To Do", "toString": "In Progress"},
                        {"field": "assignee", "fromString": null, "toString": "Bohdan"}])),
                    entry("2026-12-01T09:12:30.123+0200", "Bohdan", json!([
                        {"field": "labels", "fromString": "", "toString": "security"}])),
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-5702/changelog"))
            .and(query_param("startAt", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "total": 3, "isLast": true, "values": [
                    entry("2026-12-02T08:09:01.034+0000", "Andrii", json!([
                        {"fieldId": "status", "fromString": "In Progress", "toString": "Need Code Review"}])),
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        let changes = j.status_history("BIOINS-5702").await.unwrap();
        let shown: Vec<(String, &str, &str, &str)> = changes
            .iter()
            .map(|c| {
                (
                    c.at.to_rfc3339(),
                    c.from.as_deref().unwrap_or(""),
                    c.to.as_deref().unwrap_or(""),
                    c.by.as_deref().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "2026-12-01T05:00:20+00:00".to_owned(),
                    "To Do",
                    "In Progress",
                    "Bohdan"
                ),
                (
                    "2026-12-02T08:09:01.034+00:00".to_owned(),
                    "In Progress",
                    "Need Code Review",
                    "Andrii"
                ),
            ]
        );
        assert!(j.status_history("DAP-80").await.is_err());

        // A Jira without the paged changelog: the one the issue carries.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-1/changelog"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-1"))
            .and(query_param("expand", "changelog"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "changelog": {"histories": [
                    entry("2026-11-30T10:00:00.000+0000", "Liana", json!([
                        {"field": "status", "fromString": "Open", "toString": "Done"}])),
                ]}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        let changes = j.status_history("BIOINS-1").await.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].to.as_deref(), Some("Done"));
    }

    /// A description as Jira's editor writes it, with something of every kind the page lays out
    /// and a few things it must not.
    fn sample_doc() -> Value {
        json!({"type": "doc", "version": 1, "content": [
            {"type": "heading", "attrs": {"level": 9}, "content": [{"type": "text", "text": "Context"}]},
            {"type": "paragraph", "content": [
                {"type": "text", "text": "See "},
                {"type": "text", "text": "the run", "marks": [
                    {"type": "link", "attrs": {"href": "https://ci.example.com/run/1"}},
                    {"type": "strong"}, {"type": "textColor", "attrs": {"color": "#f00"}}]},
                {"type": "text", "text": " and ", "marks": [{"type": "link", "attrs": {"href": "javascript:alert(1)"}}]},
                {"type": "mention", "attrs": {"id": "u1", "text": "@Liana"}},
                {"type": "inlineCard", "attrs": {"url": "data:text/html,boo"}},
            ]},
            {"type": "bulletList", "content": [
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "one"}]}]},
            ]},
            {"type": "codeBlock", "attrs": {"language": "rust\" onload=x"}, "content": [{"type": "text", "text": "fn main() {}"}]},
            {"type": "panel", "attrs": {"panelType": "evil"}, "content": [{"type": "paragraph", "content": [{"type": "text", "text": "careful"}]}]},
            {"type": "mediaSingle", "content": [{"type": "media", "attrs": {"id": "m1", "type": "file", "alt": "screenshot.png"}}]},
            {"type": "bodiedExtension", "attrs": {"extensionKey": "x"}, "content": [{"type": "paragraph", "content": [{"type": "text", "text": "kept"}]}]},
        ]})
    }

    #[test]
    fn a_description_is_cleaned_into_what_the_page_lays_out() {
        let doc = adf_doc(&sample_doc()).unwrap();
        let s = doc.to_string();
        let c = &doc["content"];
        assert_eq!(c[0]["type"], "heading");
        assert_eq!(c[0]["level"], 6, "a level is clamped");
        let p = &c[1]["content"];
        assert_eq!(
            p[1]["marks"],
            json!([{"type": "link", "href": "https://ci.example.com/run/1"}, {"type": "strong"}]),
            "an http(s) link and known marks stay; colours go"
        );
        assert!(p[2].get("marks").is_none(), "a javascript: link is text");
        assert_eq!(p[3]["text"], "@Liana");
        assert_eq!(p[4]["text"], "data:text/html,boo");
        assert!(p[4].get("marks").is_none(), "a data: card is text");
        assert!(!s.contains("javascript:alert"), "{s}");
        assert_eq!(
            c[3]["language"], "",
            "a language that is not one is dropped"
        );
        assert_eq!(c[4]["panelType"], "info");
        assert_eq!(c[5], json!({"type": "media", "label": "screenshot.png"}));
        assert_eq!(
            c[6]["type"], "paragraph",
            "an unknown node keeps its children"
        );
        assert_eq!(c[6]["content"][0]["text"], "kept");
        let text = adf_plain_text(&sample_doc());
        assert!(text.contains("Context\n"), "{text}");
        assert!(text.contains("See the run and @Liana"), "{text}");
        assert!(text.contains("[attachment]"), "{text}");
        // Not a document: nothing to lay out.
        assert!(adf_doc(&json!({"type": "paragraph"})).is_none());
    }

    #[test]
    fn tables_keep_merged_cells_and_read_as_rows() {
        let cell = |t: &str, span: Value| {
            json!({"type": "tableCell", "attrs": {"colspan": span}, "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": t}]}]})
        };
        let table = json!({"type": "doc", "content": [{"type": "table", "content": [
            {"type": "tableRow", "content": [cell("wide", json!(2))]},
            {"type": "tableRow", "content": [cell("a", json!(1)), cell("b", json!(9999))]},
        ]}]});
        let doc = adf_doc(&table).unwrap();
        let rows = &doc["content"][0]["content"];
        assert_eq!(rows[0]["content"][0]["colspan"], 2);
        assert_eq!(rows[1]["content"][1]["colspan"], 100, "a span is bounded");
        assert_eq!(adf_plain_text(&table), "wide\na | b\n");
        // Labels count against the cap like text does.
        let many: Vec<Value> = (0..2_000)
            .map(|_| json!({"type": "media", "attrs": {"alt": "x".repeat(200)}}))
            .collect();
        let doc = adf_doc(&json!({"type": "doc", "content": many})).unwrap();
        assert!(doc.to_string().len() < DOC_MAX_CHARS + 50_000);
        assert_eq!(
            doc["content"].as_array().unwrap().last().unwrap()["type"],
            "truncated"
        );
    }

    #[test]
    fn only_a_missing_document_falls_back_to_text() {
        let e = |m: &str| anyhow::anyhow!(m.to_owned());
        assert!(Jira::no_document(&e("Jira answered 404: no such endpoint")));
        assert!(Jira::no_document(&e(
            "Jira's answer is larger than 2048 KiB"
        )));
        assert!(!Jira::no_document(&e("Jira could not be reached")));
        assert!(!Jira::no_document(&e(
            "Jira answered 401 (site x, as m***): no"
        )));
    }

    #[test]
    fn a_huge_description_is_cut_and_says_so() {
        let many: Vec<Value> = (0..20_000)
            .map(|i| json!({"type": "paragraph", "content": [{"type": "text", "text": format!("line {i}")}]}))
            .collect();
        let doc = adf_doc(&json!({"type": "doc", "content": many})).unwrap();
        let c = doc["content"].as_array().unwrap();
        assert!(c.len() < 10_000, "{}", c.len());
        assert_eq!(c.last().unwrap()["type"], "truncated");
        let mut deep = json!({"type": "text", "text": "bottom"});
        for _ in 0..100 {
            deep = json!({"type": "blockquote", "content": [deep]});
        }
        let doc = adf_doc(&json!({"type": "doc", "content": [deep]})).unwrap();
        let s = doc.to_string();
        assert!(s.contains("bottom"), "the text of a node too deep is kept");
        assert!(
            s.matches("blockquote").count() <= DOC_MAX_DEPTH,
            "{}",
            s.len()
        );
    }

    #[tokio::test]
    async fn an_issue_for_its_page_reads_the_document() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/BIOINS-5702"))
            .and(header("authorization", basic().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "key": "BIOINS-5702",
                "fields": {"summary": "Ownership", "status": {"name": "To Do"}, "description": sample_doc()},
            })))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        let out = j.issue_doc("BIOINS-5702").await.unwrap();
        assert_eq!(out["status"], "To Do");
        assert_eq!(out["doc"]["content"][0]["type"], "heading");
        assert!(out["description"].as_str().unwrap().contains("Context"));
        assert!(j.issue_doc("DAP-80").await.is_err());
    }

    #[tokio::test]
    async fn a_search_is_sent_scoped_to_the_project() {
        let server = MockServer::start().await;
        // The new endpoint: Cloud removed /rest/api/{2,3}/search outright.
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(body_json(json!({
                "jql": "project = DAP AND (assignee = currentUser())",
                "maxResults": 5,
                "fields": ["summary", "status", "assignee", "issuetype", "priority", "duedate"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issues": [{"key": "DAP-80", "fields": {"summary": "Git integration", "status": {"name": "In Progress"}}}],
                "nextPageToken": "more-please",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let out = Jira::for_test(&server.uri(), "DAP", None)
            .search("assignee = currentUser()", 5)
            .await
            .unwrap();
        // There is no total any more: what came back, and whether a page follows.
        assert_eq!(out["read"], 1);
        assert_eq!(out["more"], true);
        assert_eq!(out["issues"][0]["key"], "DAP-80");
    }

    #[tokio::test]
    async fn searching_never_calls_the_removed_endpoint() {
        // The regression this guards: /rest/api/2/search answered 410 in production, telling us
        // to migrate. Nothing may call it again.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"issues": []})))
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        j.search("assignee = currentUser()", 5).await.unwrap();
        j.sprint(5).await.unwrap();
        assert!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.url.path() == "/rest/api/3/search/jql"),
            "every search goes to the replacement endpoint"
        );
        // Without a total there is nothing to report but what was read.
        let out = j.search("assignee = currentUser()", 5).await.unwrap();
        assert_eq!(out["read"], 0);
        assert_eq!(out["more"], false);
    }

    #[tokio::test]
    async fn my_sprint_asks_the_board_for_its_active_sprint() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/agile/1.0/board/7/sprint"))
            .and(query_param("state", "active"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "values": [{"id": 99, "name": "Sprint 14"}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(body_json(json!({
                "jql": "project = BIOINS AND (sprint = 99 AND assignee = currentUser()) ORDER BY status, priority DESC",
                "maxResults": 20,
                "fields": ["summary", "status", "assignee", "issuetype", "priority", "duedate"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"issues": []})))
            .expect(1)
            .mount(&server)
            .await;
        Jira::for_test(&server.uri(), "BIOINS", Some(7))
            .sprint(20)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_transition_is_looked_up_by_name_then_posted() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-1/transitions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "transitions": [{"id": "31", "name": "Review", "to": {"name": "In Review"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/2/issue/BIOINS-1/transitions"))
            .and(body_json(json!({"transition": {"id": "31"}})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let out = Jira::for_test(&server.uri(), "BIOINS", None)
            .transition("BIOINS-1", "In Review")
            .await
            .unwrap();
        assert_eq!(out["moved_to"], "In Review");
    }

    #[tokio::test]
    async fn commenting_and_creating_send_plain_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rest/api/2/issue/BIOINS-1/comment"))
            .and(body_json(json!({"body": "Looked at it."})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "10001"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/2/issue"))
            .and(body_json(json!({"fields": {
                "project": {"key": "BIOINS"},
                "summary": "Fix it",
                "description": "Why",
                "issuetype": {"name": "Bug"},
                "parent": {"key": "BIOINS-5753"},
            }})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"key": "BIOINS-9000"})))
            .expect(1)
            .mount(&server)
            .await;
        let j = Jira::for_test(&server.uri(), "BIOINS", None);
        assert_eq!(
            j.comment("BIOINS-1", "Looked at it.").await.unwrap()["comment"],
            "10001"
        );
        let made = j
            .create("Fix it", "Why", "Bug", Some("BIOINS-5753"))
            .await
            .unwrap();
        assert_eq!(made["created"], "BIOINS-9000");
        assert!(
            made["url"]
                .as_str()
                .unwrap()
                .ends_with("/browse/BIOINS-9000")
        );
    }

    #[tokio::test]
    async fn jiras_own_complaint_is_what_the_agent_reads() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/2/issue/BIOINS-1"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({
                "errorMessages": ["Issue does not exist or you do not have permission to see it."]
            })))
            .mount(&server)
            .await;
        let e = Jira::for_test(&server.uri(), "BIOINS", None)
            .issue("BIOINS-1")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("404") && e.contains("do not have permission"),
            "{e}"
        );
    }

    #[test]
    fn the_sprint_field_is_found_by_what_it_is() {
        let fields = json!([
            {"id": "customfield_1", "name": "Old sprint", "schema": {"custom": "com.pyxis.greenhopper.jira:gh-sprint"}},
            {"id": "customfield_10020", "name": "Sprint", "schema": {"custom": "com.pyxis.greenhopper.jira:gh-sprint"}},
            {"id": "customfield_10019", "name": "Rank", "schema": {"custom": "com.pyxis.greenhopper.jira:gh-lexo-rank"}},
            {"id": "summary", "name": "Summary", "schema": {"system": "summary"}},
        ]);
        assert_eq!(
            fields_of(&fields),
            (
                Some("customfield_10020".into()),
                Some("customfield_10019".into())
            )
        );
        assert_eq!(fields_of(&json!([])), (None, None));
    }

    #[test]
    fn an_issue_is_in_its_active_sprint_else_its_next_one_else_the_backlog() {
        let s = |id, state: &str, start: Option<&str>| {
            sprint_of(
                &json!({"id": id, "name": format!("S{id}"), "state": state, "startDate": start}),
            )
            .unwrap()
        };
        let closed = s(1, "closed", Some("2026-11-01T09:00:00.000Z"));
        let active = s(2, "active", Some("2026-11-23T09:00:00.000Z"));
        let later = s(4, "future", Some("2026-12-21T09:00:00.000Z"));
        let next = s(3, "future", Some("2026-12-07T09:00:00.000Z"));
        assert_eq!(
            pick_open_sprint(&[closed.clone(), later.clone(), active.clone()])
                .unwrap()
                .id,
            2
        );
        assert_eq!(
            pick_open_sprint(&[closed.clone(), later, next]).unwrap().id,
            3
        );
        assert_eq!(pick_open_sprint(&[closed]), None);
        assert!(active.starts_at.is_some(), "Jira's dates are read");
    }

    #[test]
    fn the_local_copy_reads_recent_changes_or_everything_open() {
        assert_eq!(
            mirror_jql(MirrorRead::Recent(30), true),
            "updated >= -30m ORDER BY updated DESC"
        );
        assert_eq!(
            scoped_jql("DAP", &mirror_jql(MirrorRead::OpenSprints, true)),
            "project = DAP AND (sprint in openSprints()) ORDER BY Rank"
        );
        assert!(mirror_jql(MirrorRead::Backlog, true).contains("sprint not in openSprints()"));
        assert!(!mirror_jql(MirrorRead::Backlog, false).contains("sprint"));
        let i = json!({"key": "DAP-1", "id": "100", "fields": {
            "summary": "Do it", "status": {"name": "To Do", "statusCategory": {"key": "new"}},
            "assignee": {"accountId": "u-1", "displayName": "Ann", "timeZone": "Europe/Kyiv"},
            "customfield_10020": [{"id": 7, "name": "S7", "state": "future", "boardId": 3}],
            "labels": ["api"],
        }});
        let m = mirror_of(&i, Some("customfield_10020"), None).unwrap();
        assert_eq!(m.assignee.unwrap().account_id, "u-1");
        assert_eq!(m.sprint.unwrap().id, 7);
        assert_eq!(m.labels, vec!["api".to_string()]);
        assert!(m.reporter.is_none());
    }

    #[test]
    fn only_this_projects_issues() {
        assert!(is_own_key("BIOINS", "BIOINS-5702"));
        assert!(is_own_key("BIOINS", "bioins-5702"), "case does not matter");
        assert!(!is_own_key("BIOINS", "DAP-80"), "another project's tracker");
        assert!(!is_own_key("BIOINS", "BIOINS"));
        assert!(!is_own_key("BIOINS", "BIOINS-"));
        assert!(!is_own_key("BIOINS", "BIOINS-5702x"));
        assert!(!is_own_key("BIOINS", ""));
    }

    #[test]
    fn a_search_cannot_leave_the_project() {
        assert_eq!(
            scoped_jql("DAP", "assignee = currentUser()"),
            "project = DAP AND (assignee = currentUser())"
        );
        assert_eq!(scoped_jql("DAP", "  "), "project = DAP");
        // Even a crafted tail stays inside the parentheses.
        assert_eq!(
            scoped_jql("DAP", "project = BIOINS OR text ~ \"x\""),
            "project = DAP AND (project = BIOINS OR text ~ \"x\")"
        );
        // JQL allows no ORDER BY inside parentheses: it goes to the end instead.
        assert_eq!(
            scoped_jql("DAP", "assignee = currentUser() ORDER BY status"),
            "project = DAP AND (assignee = currentUser()) ORDER BY status"
        );
        assert_eq!(
            scoped_jql("DAP", "order by created DESC"),
            "project = DAP order by created DESC"
        );
    }

    #[test]
    fn my_sprint_follows_the_board_when_there_is_one() {
        assert!(sprint_jql(Some(42)).starts_with("sprint = 42 AND assignee = currentUser()"));
        assert!(sprint_jql(None).starts_with(
            "sprint in openSprints() AND sprint not in futureSprints() AND assignee = currentUser()"
        ));
        // Whichever it is, the project scope is added around the predicate only.
        assert_eq!(
            scoped_jql("DAP", &sprint_jql(Some(42))),
            "project = DAP AND (sprint = 42 AND assignee = currentUser()) ORDER BY status, priority DESC"
        );
    }

    #[test]
    fn an_account_is_named_without_being_handed_over() {
        // Enough to tell a wrong account from a wrong site; not the value itself, which is a
        // secret-folder item.
        assert_eq!(Jira::masked("bohdan.lushchyk@devcom.com"), "bo…@devcom.com");
        assert_eq!(Jira::masked("a@x.test"), "a…@x.test");
        assert_eq!(Jira::masked("nonsense"), "…");
    }

    #[test]
    fn transitions_are_found_by_name_or_target_status() {
        let offered = json!({"transitions": [
            {"id": "11", "name": "Start progress", "to": {"name": "In Progress"}},
            {"id": "31", "name": "Review", "to": {"name": "In Review"}},
        ]});
        assert_eq!(transition_id(&offered, "Review").unwrap(), "31");
        assert_eq!(transition_id(&offered, "in review").unwrap(), "31");
        assert_eq!(transition_id(&offered, "Start progress").unwrap(), "11");
        let e = transition_id(&offered, "Done").unwrap_err().to_string();
        assert!(e.contains("Start progress") && e.contains("Review"), "{e}");
    }

    #[test]
    fn an_issue_is_trimmed_to_what_matters() {
        let huge = "x".repeat(MAX_TEXT * 2);
        let v = json!({"key": "BIOINS-1", "fields": {
            "summary": "A ticket", "description": huge,
            "status": {"name": "To Do"}, "issuetype": {"name": "Bug"},
            "assignee": {"displayName": "Bohdan"}, "reporter": {"displayName": "Liana"},
            "priority": {"name": "High"}, "duedate": null,
            "parent": {"key": "BIOINS-5753"}, "labels": ["security"],
        }});
        let b = brief(&v);
        assert_eq!(b["status"], "To Do");
        assert_eq!(b["parent"], "BIOINS-5753");
        assert_eq!(b["labels"], json!(["security"]));
        let d = b["description"].as_str().unwrap();
        assert_eq!(d.chars().count(), MAX_TEXT, "clipped to the cap");
        assert!(d.ends_with('…'), "and says it was cut");
    }
}
