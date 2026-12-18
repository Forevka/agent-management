//! What a task is about in somebody else's tracker.
//!
//! The fleet's own key (`F-41`) names a task; a link says which outside thing it belongs to —
//! the Jira ticket it came from, the merge request it opened, a pull request, a page. The one
//! that matters most is usually discovered during the work rather than known at the start, which
//! is why an agent can record its own (`fleet agent link`), and why these are rows rather than a
//! field on the task.
//!
//! A link is a *claim*, not a capability: recording `BIOINS-5068` gives nobody access to it. The
//! fleet already decides separately whether an agent may read a project's Jira (see `jira`), and
//! nothing here changes that. The one thing a ticket linked to a task lets its agent do is move
//! that ticket's status, in its own project's Jira only (see `tools`), as its work moves.
//!
//! A merge request linked to a task that has a ticket is told to the orchestrator, once, so the
//! ticket follows the work even when the agent did not move it (BIOINS-6049 stayed in its old
//! status for want of that); and a merge request's address in an agent's closing summary is
//! linked for it, when it forgot (see [`from_summary`]).

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::core::Orchestrator;

/// The kinds of thing a task can point at. Stored as text, so a tracker nobody has thought of
/// yet needs no migration and an unknown kind degrades to a plain chip.
pub const KINDS: [&str; 4] = ["jira", "mr", "pr", "url"];

#[derive(Debug, Clone, FromRow)]
pub struct LinkRow {
    pub id: i64,
    pub task_id: String,
    pub kind: String,
    pub ref_: String,
    pub url: Option<String>,
    pub added_by: String,
}

/// Reads what a person wrote and works out what they meant.
///
/// `BIOINS-5068` is a ticket, `!940` a merge request, `#482` a pull request, and anything that
/// starts with `http` is just itself. A bare word is refused rather than guessed at: a link
/// nobody can follow and nobody can read is worse than no link.
pub fn classify(raw: &str) -> Result<(String, String)> {
    let s = raw.trim();
    ensure!(!s.is_empty(), "say what to link to");
    ensure!(
        s.len() <= 500,
        "that is too long to be a ticket reference ({} characters)",
        s.len()
    );
    if s.starts_with("http://") || s.starts_with("https://") {
        // One unbroken address: a link is shown and quoted in many places, and one with a
        // newline in it could pass for other text there.
        ensure!(
            !s.chars().any(|c| c.is_whitespace() || c.is_control()),
            "a link is one address, without spaces or line breaks"
        );
        return Ok(("url".into(), s.to_owned()));
    }
    if let Some(n) = s.strip_prefix('!')
        && n.chars().all(|c| c.is_ascii_digit())
        && !n.is_empty()
    {
        return Ok(("mr".into(), s.to_owned()));
    }
    if let Some(n) = s.strip_prefix('#')
        && n.chars().all(|c| c.is_ascii_digit())
        && !n.is_empty()
    {
        return Ok(("pr".into(), s.to_owned()));
    }
    // A Jira key: letters, a dash, digits. Deliberately not the fleet's own prefix — `F-41`
    // names a task here, and a task cannot be an external ticket for itself.
    if let Some((prefix, n)) = s.split_once('-')
        && !prefix.is_empty()
        && prefix.chars().all(|c| c.is_ascii_alphanumeric())
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit())
    {
        if crate::model::parse_task_key(s).is_some() {
            bail!("{s} is this fleet's own task key, not an external ticket");
        }
        return Ok(("jira".into(), s.to_ascii_uppercase()));
    }
    bail!(
        "{s:?} is not something I can link to: a ticket (BIOINS-5068), a merge request (!940), \
         a pull request (#482), or a URL"
    )
}

/// Attaches a link to a task, resolving a URL for it where the fleet knows one.
///
/// Adding the same thing twice is not an error: the second one is simply already there, which is
/// what an agent retrying a step needs.
pub async fn add(o: &Orchestrator, task_id: &str, raw: &str, added_by: &str) -> Result<LinkRow> {
    let (kind, reference) = classify(raw)?;
    let task = o.task(task_id).await?.with_context_task(task_id)?;
    // A planner's estimate session is about its ticket, never the work on it: a link would make
    // it look like that work (`roadmap::adopt`, the board), whoever added it.
    anyhow::ensure!(
        !task.is_estimate(),
        "{} is a planner's estimate session: it takes no links",
        task.id
    );
    let url = resolve_url(o, &task.project, &kind, &reference).await;
    // Whether this made the row (`xmax` is 0 only for a row the statement inserted), so a link
    // said again tells nobody twice.
    let new: bool = sqlx::query_scalar(
        "insert into task_links (task_id, kind, ref, url, added_by) values ($1, $2, $3, $4, $5)
         on conflict (task_id, kind, ref) do update set url = coalesce(excluded.url, task_links.url)
         returning (xmax = 0)",
    )
    .bind(&task.id)
    .bind(&kind)
    .bind(&reference)
    .bind(&url)
    .bind(added_by)
    .fetch_one(&o.db)
    .await?;
    o.audit(
        added_by,
        "task.link",
        json!({"task": task.id, "kind": kind, "ref": reference}),
    )
    .await;
    // The orchestrator linking it (a task it made from a ticket, a link it added itself) knows
    // already.
    if new && added_by != "orchestrator" && is_review(&kind, &reference) {
        tell_of_review(o, &task, &kind, &reference).await;
    }
    Ok(sqlx::query_as(
        "select id, task_id, kind, ref as ref_, url, added_by from task_links
         where task_id = $1 and kind = $2 and ref = $3",
    )
    .bind(&task.id)
    .bind(&kind)
    .bind(&reference)
    .fetch_one(&o.db)
    .await?)
}

/// Removes a link. Returns whether there was one.
pub async fn remove(o: &Orchestrator, task_id: &str, raw: &str, actor: &str) -> Result<bool> {
    let (kind, reference) = classify(raw)?;
    let task = o.task(task_id).await?.with_context_task(task_id)?;
    let gone = sqlx::query("delete from task_links where task_id = $1 and kind = $2 and ref = $3")
        .bind(&task.id)
        .bind(&kind)
        .bind(&reference)
        .execute(&o.db)
        .await?
        .rows_affected()
        > 0;
    if gone {
        o.audit(
            actor,
            "task.unlink",
            json!({"task": task.id, "kind": kind, "ref": reference}),
        )
        .await;
    }
    Ok(gone)
}

/// Every link of one task, oldest first.
pub async fn of_task(o: &Orchestrator, task_id: &str) -> Result<Vec<LinkRow>> {
    Ok(sqlx::query_as(
        "select id, task_id, kind, ref as ref_, url, added_by from task_links
         where task_id = $1 order by id",
    )
    .bind(task_id)
    .fetch_all(&o.db)
    .await?)
}

/// The links of many tasks at once, for a page that shows a lot of them.
pub async fn of_tasks(o: &Orchestrator, ids: &[String]) -> Result<Vec<LinkRow>> {
    Ok(sqlx::query_as(
        "select id, task_id, kind, ref as ref_, url, added_by from task_links
         where task_id = any($1) order by id",
    )
    .bind(ids)
    .fetch_all(&o.db)
    .await?)
}

/// Whether a link names a merge or pull request: `!940`, `#482`, or the page of one.
fn is_review(kind: &str, reference: &str) -> bool {
    match kind {
        "mr" | "pr" => true,
        "url" => review_page(reference).is_some(),
        _ => false,
    }
}

/// A merge or pull request's page (`https://host/group/repo/-/merge_requests/2953`,
/// `https://github.com/o/r/pull/482`), cut to the request itself (no `/diffs`, query or anchor),
/// with the short form a person says (`!2953`, `#482`). `None` for anything else, and for an
/// address with credentials in it, which is never repeated anywhere.
pub(crate) fn review_page(raw: &str) -> Option<(String, String)> {
    let mut u = reqwest::Url::parse(raw).ok()?;
    if !matches!(u.scheme(), "https" | "http")
        || u.host_str().is_none()
        || raw.len() > 300
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return None;
    }
    let (path, short) = {
        let segments: Vec<&str> = u.path_segments()?.collect();
        // At least a group and a repository before it.
        let (i, mark) = segments
            .iter()
            .enumerate()
            .skip(2)
            .find_map(|(i, s)| match *s {
                "merge_requests" => Some((i, '!')),
                "pull" => Some((i, '#')),
                _ => None,
            })?;
        let n = segments.get(i + 1)?;
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        (
            format!("/{}", segments[..=i + 1].join("/")),
            format!("{mark}{n}"),
        )
    };
    u.set_path(&path);
    u.set_query(None);
    u.set_fragment(None);
    Some((u.to_string(), short))
}

/// The merge and pull request pages named in a text, each once, in the order they appear.
/// Addresses only: a bare `!940` in a summary often names someone else's merge request.
pub(crate) fn review_pages(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    let words = text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '<' | '>' | '[' | ']' | '"' | '\'' | '`' | ','
            )
    });
    for word in words {
        let Some(start) = word.find("https://").or_else(|| word.find("http://")) else {
            continue;
        };
        let word = word[start..].trim_end_matches(['.', ';', ':', '!', '?', '*']);
        if let Some(page) = review_page(word)
            && !found.iter().any(|(u, _)| *u == page.0)
        {
            found.push(page);
        }
        if found.len() == 5 {
            break;
        }
    }
    found
}

/// A backstop for an agent that never ran `fleet agent link`: when a task finishes (`complete`)
/// carrying no merge or pull request at all, and its closing summary gives the address of exactly
/// one, that one is linked (the agent's own words about its own work), and the orchestrator is
/// told as for any link ([`tell_of_review`]). Several addresses are only told to the orchestrator
/// as candidates: a summary also names the merge requests the work read or rebased on. The link
/// moves nothing in Jira (no `roadmap::on_link`): a roadmap ticket moves on the agent's own link,
/// never on the fleet's reading of its prose. Best-effort: the task is finished either way.
pub async fn from_summary(o: &Orchestrator, task: &crate::model::TaskRow, summary: &str) {
    let pages = review_pages(summary);
    if pages.is_empty() {
        return;
    }
    let carries = match of_task(o, &task.id).await {
        Ok(links) => links.iter().any(|l| is_review(&l.kind, &l.ref_)),
        Err(e) => {
            tracing::warn!("reading {}'s links failed: {e:#}", task.id);
            return;
        }
    };
    if carries {
        return;
    }
    match pages.as_slice() {
        [(page, _)] => {
            if let Err(e) = add(o, &task.id, page, "orchestrator (from its summary)").await {
                tracing::warn!("linking {page} to {} failed: {e:#}", task.id);
            }
        }
        several => crate::tasks::notify_brain(
            o,
            task,
            format!(
                "[Task {} finished with no merge request linked; its summary names several] {}. \
                 If one is its own, link it: `fleet agent link <address> --task {}`.",
                task.key(),
                // The agent's text (its host and path are its own words), quoted.
                several
                    .iter()
                    .map(|(page, _)| crate::tasks::untrusted(page, 300))
                    .collect::<Vec<_>>()
                    .join(", "),
                task.key()
            ),
        ),
    }
}

/// Tells the orchestrator that a task linked a merge request while it has a ticket of its
/// project's Jira that is not on the roadmap (the roadmap moves its own tickets), with where the
/// ticket stands: the agent may have moved it, and if not, the orchestrator does.
async fn tell_of_review(
    o: &Orchestrator,
    task: &crate::model::TaskRow,
    kind: &str,
    reference: &str,
) {
    let tickets: Vec<(String, Option<String>)> = match sqlx::query_as(
        "select l.ref, (select i.status from jira_issues i where i.jira_key = l.ref
                         order by i.last_seen desc limit 1)
           from task_links l
           join tasks t on t.id = l.task_id
           join projects p on p.slug = t.project
          where l.task_id = $1 and l.kind = 'jira'
            and split_part(l.ref, '-', 1) = upper(p.jira_key)
            and not exists (select 1 from roadmap_items r
                             where r.task_id = l.task_id and r.jira_key = l.ref)
          order by l.id",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await
    {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("reading {}'s tickets failed: {e:#}", task.id);
            return;
        }
    };
    let Some((first, _)) = tickets.first() else {
        return;
    };
    let what = if kind == "pr" || (kind == "url" && reference.contains("/pull/")) {
        "pull request"
    } else {
        "merge request"
    };
    // What the agent gave, as little of it as says which: `!N` and `#N` are digits after their
    // mark (`classify`), and an address is the request's page as `review_page` cuts it.
    let at = match kind {
        // An address's host and path are the agent's own words: quoted, like all of it.
        "url" => crate::tasks::untrusted(
            &review_page(reference)
                .map(|(page, _)| page)
                .unwrap_or_else(|| reference.to_owned()),
            300,
        ),
        _ => reference.to_owned(),
    };
    let stands: Vec<String> = tickets
        .iter()
        .map(|(key, status)| match status {
            Some(s) => format!("{key} is \"{}\"", s.chars().take(60).collect::<String>()),
            None => format!("{key} (not in the fleet's copy of Jira)"),
        })
        .collect();
    crate::tasks::notify_brain(
        o,
        task,
        format!(
            "[Task {} linked its {what} {at}; its ticket{} {}] Move the ticket in Jira if its \
             agent has not, to the status this project's workflow uses for work in review: \
             `fleet agent jira transition {first} --project {} --to \"...\"`.",
            task.key(),
            if tickets.len() == 1 { "" } else { "s" },
            stands.join(", "),
            task.project
        ),
    );
}

pub fn json(l: &LinkRow) -> Value {
    json!({"id": l.id, "kind": l.kind, "ref": l.ref_, "url": l.url, "added_by": l.added_by})
}

/// Where a reference points, when the fleet can work it out.
///
/// Only Jira is resolvable today: the project's own site is configured, so a ticket key is enough
/// to build a URL. A merge request or pull request names a number in a repository the
/// orchestrator has never been told about, so it stays a readable chip until someone links the
/// URL itself.
async fn resolve_url(
    o: &Orchestrator,
    project: &str,
    kind: &str,
    reference: &str,
) -> Option<String> {
    match kind {
        "url" => Some(reference.to_owned()),
        "jira" => {
            let jira = crate::jira::for_project(o, project).await.ok()?;
            Some(format!("https://{}/browse/{reference}", jira.site()))
        }
        _ => None,
    }
}

/// `context` for the one error every function here can hit, said the same way each time.
trait TaskContext {
    fn with_context_task(self, id: &str) -> Result<crate::model::TaskRow>;
}

impl TaskContext for Option<crate::model::TaskRow> {
    fn with_context_task(self, id: &str) -> Result<crate::model::TaskRow> {
        self.ok_or_else(|| anyhow::anyhow!("no task {id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{classify, is_review, review_pages};

    /// A summary's merge and pull request addresses are found however they are written (bare,
    /// in Markdown, at the end of a sentence, on a page of the request), each once and cut to
    /// the request; a bare `!N`, an issue, a list page or an address with credentials is not.
    #[test]
    fn a_summary_names_its_merge_requests_by_address() {
        let mr = "https://gitlab.example.com/g/sub/p/-/merge_requests/2953";
        let pr = "https://github.com/o/r/pull/482";
        let summary = format!(
            "Opened [!2953]({mr}/diffs?view=inline#note_1). Also {pr}. Again: <{mr}>, and !77, \
             https://gitlab.example.com/g/p/-/issues/5, https://github.com/o/r/pulls, \
             https://bot:pw@gitlab.example.com/g/p/-/merge_requests/9"
        );
        assert_eq!(
            review_pages(&summary),
            vec![(mr.into(), "!2953".into()), (pr.into(), "#482".into())]
        );
        assert!(review_pages("Merged !940 into main.").is_empty());
        assert!(is_review("url", mr) && is_review("mr", "!1") && is_review("pr", "#2"));
        assert!(!is_review("url", "https://example.test/notes") && !is_review("jira", "A-1"));
    }

    #[test]
    fn a_reference_is_read_as_what_it_looks_like() {
        assert_eq!(
            classify("BIOINS-5068").unwrap(),
            ("jira".into(), "BIOINS-5068".into())
        );
        // Said in lower case, stored the way the tracker writes it.
        assert_eq!(
            classify(" dap-356 ").unwrap(),
            ("jira".into(), "DAP-356".into())
        );
        assert_eq!(classify("!940").unwrap(), ("mr".into(), "!940".into()));
        assert_eq!(classify("#482").unwrap(), ("pr".into(), "#482".into()));
        let url = "https://gitlab.example.com/g/p/-/merge_requests/940";
        assert_eq!(classify(url).unwrap(), ("url".into(), url.into()));
    }

    #[test]
    fn the_fleets_own_key_is_not_an_external_ticket() {
        let e = classify("F-41").unwrap_err().to_string();
        assert!(e.contains("own task key"), "{e}");
    }

    #[test]
    fn a_reference_nobody_could_follow_is_refused_rather_than_guessed() {
        for bad in [
            "",
            "   ",
            "the jira ticket",
            "!",
            "#",
            "#abc",
            "-5068",
            "ABC-",
        ] {
            assert!(classify(bad).is_err(), "{bad:?} should not be a link");
        }
    }
}
