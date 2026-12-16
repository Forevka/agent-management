//! Questionnaires: many questions in one item (`fleet agent ask --form q.json`).
//!
//! An `ask` is one question. When an agent has many (a refinement round, a meeting's open points),
//! one `ask` per question buries the owner in cards, and one `ask` holding them all as text cannot
//! be answered question by question (Q-283…304). A questionnaire is one item whose questions, in
//! sections, each have their own options, a recommended one and room for the owner's own words; it
//! is answered on one web page, with a draft kept on the server as they go, and every answer
//! becomes a decision (`decisions`, D-n) the agent and the owner can read later.
//!
//! It is the owner's alone (`human::owner_only`, and triage never takes it: it is not one of
//! `triage::ROUTED`). Telegram shows a card with the web link and, when every question has one,
//! "Accept all recommended", confirmed in a message of its own as Not needed is.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    Orchestrator,
    chat::{Button, From, Keyboard, Notify, clip, esc},
    human::{self, Answer, By},
    model::HumanItemRow,
    tasks,
};

/// The item kind.
pub const KIND: &str = "questionnaire";

/// The most questions one questionnaire holds: more is a document, not a set of questions.
pub const MAX_QUESTIONS: usize = 40;

/// The most options one question offers.
const MAX_OPTIONS: usize = 6;

/// Cleans an agent's questionnaire into the payload kept and shown: `{title, intro, sections:
/// [{title, questions: [{text, why, options: [{label, description}], recommended, multi}]}]}`.
///
/// It takes what an agent is likely to write: a top-level `questions` list instead of sections,
/// a question's words as `text` or `question`, options as strings or `{label, description}`, the
/// recommended one by its place or its label. Everything is trimmed and clipped; options are
/// deduplicated.
pub fn payload(args: &Value) -> Result<Value> {
    let s = |v: &Value, max: usize| -> Option<String> {
        v.as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| clip(t, max))
    };
    let title = s(&args["title"], 200).context("a questionnaire needs a title")?;
    let intro = s(&args["intro"], 2000);
    let raw_sections: Vec<Value> = match (&args["sections"], &args["questions"]) {
        (Value::Array(a), _) => a.clone(),
        (_, Value::Array(q)) => vec![json!({"title": "", "questions": q})],
        _ => bail!("a questionnaire needs sections (each with questions) or questions"),
    };
    let mut sections = Vec::new();
    let mut count = 0;
    for (si, sec) in raw_sections.iter().enumerate() {
        let qs = sec["questions"]
            .as_array()
            .with_context(|| format!("section {} has no questions", si + 1))?;
        let mut questions = Vec::new();
        for q in qs {
            count += 1;
            let at = count;
            let text = s(&q["text"], 600)
                .or_else(|| s(&q["question"], 600))
                .with_context(|| format!("question {at} has no text"))?;
            let mut options: Vec<Value> = Vec::new();
            for o in q["options"].as_array().into_iter().flatten() {
                let (label, description) = match o {
                    Value::String(_) => (s(o, 120), None),
                    _ => (s(&o["label"], 120), s(&o["description"], 300)),
                };
                let Some(label) = label else { continue };
                if options.iter().any(|x| x["label"] == label.as_str()) {
                    continue;
                }
                options.push(json!({"label": label, "description": description}));
            }
            ensure!(
                (2..=MAX_OPTIONS).contains(&options.len()),
                "question {at} needs 2-{MAX_OPTIONS} different options"
            );
            let recommended = match &q["recommended"] {
                Value::Null => None,
                Value::Number(n) => Some(
                    n.as_u64()
                        .map(|i| i as usize)
                        .filter(|i| *i < options.len())
                        .with_context(|| {
                            format!("question {at}: recommended is the place of one of its options, from 0")
                        })?,
                ),
                Value::String(l) => Some(
                    options
                        .iter()
                        .position(|o| o["label"] == l.trim())
                        .with_context(|| {
                            format!("question {at}: the recommended option is not one of its options")
                        })?,
                ),
                _ => bail!("question {at}: recommended is an option's place or label"),
            };
            questions.push(json!({
                "text": text,
                "why": s(&q["why"], 400),
                "options": options,
                "recommended": recommended,
                "multi": q["multi"] == true,
            }));
        }
        if !questions.is_empty() {
            sections.push(
                json!({"title": s(&sec["title"], 120).unwrap_or_default(), "questions": questions}),
            );
        }
    }
    ensure!(
        (1..=MAX_QUESTIONS).contains(&count),
        "a questionnaire holds 1-{MAX_QUESTIONS} questions (this one has {count})"
    );
    Ok(json!({"title": title, "intro": intro, "sections": sections}))
}

/// Every question, in order across the sections: how answers are numbered.
pub fn questions(p: &Value) -> Vec<&Value> {
    p["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["questions"].as_array().into_iter().flatten())
        .collect()
}

/// One question's answer: the options picked, by their place, and the owner's own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormAnswer {
    pub picks: Vec<usize>,
    pub text: String,
}

/// The page's `form` (`[{picks: [..], text: ".."}, ..]`), one per question.
pub fn parse_form(v: &Value) -> Result<Vec<FormAnswer>> {
    v.as_array()
        .context("form is a list of answers, one per question")?
        .iter()
        .map(|a| {
            let mut picks: Vec<usize> = a["picks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    p.as_u64()
                        .map(|p| p as usize)
                        .context("a pick is an option's place")
                })
                .collect::<Result<_>>()?;
            picks.sort_unstable();
            picks.dedup();
            Ok(FormAnswer {
                picks,
                text: a["text"].as_str().unwrap_or_default().trim().to_owned(),
            })
        })
        .collect()
}

/// An answer as it is recorded and told.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub question: String,
    pub answer: String,
    pub option: Option<String>,
    pub recommended: bool,
}

/// Checks `form` against the questions and words each answer: the labels picked, then the owner's
/// own words after a dash, as an `AskUserQuestion` pick with details reads.
pub fn resolve(p: &Value, form: &[FormAnswer]) -> Result<Vec<Resolved>> {
    let qs = questions(p);
    ensure!(
        form.len() == qs.len(),
        "answer every question: {} of {} answered",
        form.len(),
        qs.len()
    );
    qs.iter()
        .zip(form)
        .enumerate()
        .map(|(i, (q, a))| {
            let n = i + 1;
            ensure!(
                !a.picks.is_empty() || !a.text.is_empty(),
                "question {n} has no answer: pick an option or write one"
            );
            ensure!(
                a.picks.len() <= 1 || q["multi"] == true,
                "question {n} takes one option"
            );
            let labels = a
                .picks
                .iter()
                .map(|j| {
                    q["options"][*j]["label"]
                        .as_str()
                        .map(str::to_owned)
                        .with_context(|| format!("question {n} has no option {j}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let option = (!labels.is_empty()).then(|| labels.join(", "));
            let answer = match (&option, a.text.is_empty()) {
                (Some(o), true) => o.clone(),
                (Some(o), false) => format!("{o} — {}", a.text),
                (None, _) => a.text.clone(),
            };
            let recommended = a.text.is_empty()
                && q["recommended"]
                    .as_u64()
                    .is_some_and(|r| a.picks == [r as usize]);
            Ok(Resolved {
                question: q["text"].as_str().unwrap_or_default().to_owned(),
                answer,
                option,
                recommended,
            })
        })
        .collect()
}

/// Every question answered with its recommended option, for "Accept all recommended"; refused
/// when a question has none (it needs the owner's own answer, on the web).
pub fn all_recommended(p: &Value) -> Result<Vec<FormAnswer>> {
    questions(p)
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let r = q["recommended"].as_u64().with_context(|| {
                format!(
                    "question {} has no recommended answer: answer it on the web",
                    i + 1
                )
            })?;
            Ok(FormAnswer {
                picks: vec![r as usize],
                text: String::new(),
            })
        })
        .collect()
}

/// Records the answers as decisions and tells the agent, as one: an answer that could not be
/// delivered (and is then reopened by `human::answer`) leaves no decisions behind.
pub(crate) async fn apply(
    o: &Arc<Orchestrator>,
    row: &HumanItemRow,
    form: Vec<FormAnswer>,
    by: &By,
) -> Result<(String, Value)> {
    let p = &row.payload.0;
    let resolved = resolve(p, &form)?;
    let task = o
        .task(
            row.task_id
                .as_deref()
                .context("questionnaire has no task")?,
        )
        .await?
        .context("task gone")?;
    let round: Option<i32> = sqlx::query_scalar("select n from refine_rounds where item_id = $1")
        .bind(row.id)
        .fetch_optional(&o.db)
        .await?;
    let mut tx = o.db.begin().await?;
    let mut ids = Vec::new();
    for (i, r) in resolved.iter().enumerate() {
        let id: i64 = sqlx::query_scalar(
            "insert into decisions (task_id, project, round, item_id, q_index, question, answer,
                                    option_label, recommended, by)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) returning id",
        )
        .bind(&task.id)
        .bind(&task.project)
        .bind(round)
        .bind(row.id)
        .bind(i as i32)
        .bind(&r.question)
        .bind(&r.answer)
        .bind(&r.option)
        .bind(r.recommended)
        .bind(by.tag())
        .fetch_one(&mut *tx)
        .await?;
        ids.push(id);
    }
    let mut text = format!(
        "[Answers to Q-{} from {}] {}\n",
        row.id,
        by_who(by),
        p["title"].as_str().unwrap_or_default()
    );
    for (i, (r, id)) in resolved.iter().zip(&ids).enumerate() {
        text.push_str(&format!(
            "{}. {}\n   → {} (D-{id}{})\n",
            i + 1,
            r.question,
            r.answer,
            if r.recommended {
                ", your recommendation"
            } else {
                ""
            }
        ));
    }
    text.push_str(
        "\nEach answer is recorded as a decision (D-n): `fleet agent decisions` lists them. \
         Keep your documents in step with them; if they change your plan, present it again, and \
         propose the Jira changes they call for.",
    );
    // A refinement round is over once its questionnaire is answered.
    sqlx::query("update refine_rounds set finished_at = now() where item_id = $1")
        .bind(row.id)
        .execute(&mut *tx)
        .await?;
    // Committed before the agent is told, so it never hears of a decision that is not there, and
    // no lock is held while the message is delivered; one that could not be delivered takes its
    // decisions back, since `human::answer` then reopens the questionnaire.
    tx.commit().await?;
    if let Err(e) = tasks::deliver(o, &task, text).await {
        sqlx::query("delete from decisions where id = any($1)")
            .bind(&ids)
            .execute(&o.db)
            .await?;
        sqlx::query("update refine_rounds set finished_at = null where item_id = $1")
            .bind(row.id)
            .execute(&o.db)
            .await?;
        return Err(e);
    }
    let range = match (ids.first(), ids.last()) {
        (Some(a), Some(b)) if a != b => format!("D-{a}…D-{b}"),
        (Some(a), _) => format!("D-{a}"),
        _ => String::new(),
    };
    let taken = resolved.iter().filter(|r| r.recommended).count();
    let summary = format!(
        "{} answers recorded as {range} ({taken} as recommended)",
        resolved.len()
    );
    let form_json: Vec<Value> = form
        .iter()
        .map(|a| json!({"picks": a.picks, "text": a.text}))
        .collect();
    Ok((
        summary.clone(),
        json!({"form": form_json, "decisions": ids, "text": summary}),
    ))
}

/// Who an agent is told answered: only ever the owner (see the module's comment).
fn by_who(by: &By) -> &'static str {
    match by {
        By::Owner => "the human",
        _ => "the orchestrator",
    }
}

/// Saves the owner's answers in progress (`[{picks, text} | null, ..]`, one per question).
pub async fn save_draft(o: &Orchestrator, id: i64, answers: &Value) -> Result<String> {
    let row = human::item(o, id).await?;
    ensure!(row.kind == KIND, "Q-{id} is not a questionnaire");
    let a = answers
        .as_array()
        .context("answers is a list, one per question")?;
    ensure!(
        a.len() <= questions(&row.payload.0).len(),
        "more answers than questions"
    );
    let saved = sqlx::query("update human_items set draft = $2 where id = $1 and state = 'open'")
        .bind(id)
        .bind(answers)
        .execute(&o.db)
        .await?
        .rows_affected();
    Ok(if saved > 0 {
        "saved".into()
    } else {
        format!("Q-{id} is {}", row.state)
    })
}

/// The card: what it is about, how many questions in which parts, the web link and, when every
/// question has a recommended answer, Accept all recommended.
pub fn card(row: &HumanItemRow, task_ref: &str, link: String) -> (String, Keyboard) {
    let p = &row.payload.0;
    let qs = questions(p);
    let parts: Vec<String> = p["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let t = s["title"].as_str().filter(|t| !t.is_empty())?;
            let n = s["questions"].as_array().map_or(0, Vec::len);
            Some(format!("• {} ({n})", esc(t)))
        })
        .collect();
    let mut kb: Keyboard = vec![vec![Button::url("Answer on the web", link)]];
    if all_recommended(p).is_ok() {
        kb.push(vec![Button::callback(
            "Accept all recommended",
            format!("qn|{}|all", row.id),
        )]);
    }
    (
        format!(
            "📝 <b>Q-{}</b>{task_ref} asks <b>{} question{}</b>: {}\n{}{}<i>Each has its options and room for your own words; answer them on the web.</i>",
            row.id,
            qs.len(),
            if qs.len() == 1 { "" } else { "s" },
            esc(p["title"].as_str().unwrap_or_default()),
            parts.join("\n"),
            if parts.is_empty() { "" } else { "\n" },
        ),
        kb,
    )
}

/// Accept all recommended (`qn|<id>|all`), its confirmation's Yes (`qn|<id>|ok`) and Back
/// (`qn|<id>|no`).
pub fn is_button(data: &str) -> bool {
    data.starts_with("qn|")
}

/// A press of one of those on the message `msg`. The first asks in a message of its own (the card
/// is never edited, so its link stays), whose Yes answers every question with its recommendation.
pub async fn button(o: &Arc<Orchestrator>, data: &str, msg: Option<i64>) -> Result<String> {
    let mut parts = data.splitn(3, '|');
    let (_, id, what) = (parts.next(), parts.next(), parts.next());
    let id: i64 = id.unwrap_or_default().parse().context("bad button")?;
    let row = human::item(o, id).await?;
    ensure!(row.kind == KIND, "Q-{id} is not a questionnaire");
    match what.unwrap_or_default() {
        "all" => {
            if row.state != "open" {
                return Ok(format!("Q-{id} is already {}", row.state));
            }
            all_recommended(&row.payload.0)?;
            let Some(msg) = msg else {
                return Ok(format!("Answer Q-{id} on the web."));
            };
            let topic =
                tasks::needs_you(o, row.project.as_deref().unwrap_or(&o.cfg.brain_project)).await?;
            let n = questions(&row.payload.0).len();
            o.chat
                .send(
                    From::Orchestrator,
                    Some(topic),
                    &format!(
                        "❔ Answer all {n} questions of <b>Q-{id}</b> with their recommended answers? Each becomes a decision its agent works from."
                    ),
                    vec![vec![
                        Button::callback("Yes, accept them", format!("qn|{id}|ok")),
                        Button::callback("Back", format!("qn|{id}|no")),
                    ]],
                    Some(msg),
                    Notify::Silent,
                )
                .await?;
            Ok("Confirm below.".into())
        }
        "ok" => {
            let said = match all_recommended(&row.payload.0) {
                // Whatever came of it (answered elsewhere meanwhile, too), the confirmation says
                // so and loses its buttons.
                Ok(form) => human::answer(o, id, Answer::Form(form), By::Owner)
                    .await
                    .unwrap_or_else(|e| format!("{e:#}")),
                Err(e) => format!("{e:#}"),
            };
            if let Some(msg) = msg {
                let _ = o
                    .chat
                    .edit(From::Orchestrator, msg, &esc(&said), vec![])
                    .await;
            }
            Ok(clip(&said, 180))
        }
        "no" => {
            let said = format!("Kept Q-{id} open.");
            if let Some(msg) = msg {
                let _ = o
                    .chat
                    .edit(From::Orchestrator, msg, &esc(&said), vec![])
                    .await;
            }
            Ok(said)
        }
        _ => bail!("unknown button"),
    }
}

/// The agent's earlier open questionnaires of the same task, replaced by its new one: the owner
/// answers the live one. Returns their ids.
///
/// In one transaction under the task's row lock, so two new ones at once leave the newer open
/// (each replaces only older ones), and an older one the owner has started answering (a saved
/// draft, read under the same lock as a draft save's row) is kept: then the new one is withdrawn
/// instead, and the agent is told why.
pub async fn replace_open(o: &Arc<Orchestrator>, task_id: &str, by_item: i64) -> Result<Vec<i64>> {
    let mut tx = o.db.begin().await?;
    sqlx::query("select 1 from tasks where id = $1 for update")
        .bind(task_id)
        .execute(&mut *tx)
        .await?;
    let started: Option<i64> = sqlx::query_scalar(
        "select id from human_items
          where task_id = $1 and kind = $2 and state = 'open' and id < $3
            and draft is not null and draft <> '[]'::jsonb
          limit 1 for update",
    )
    .bind(task_id)
    .bind(KIND)
    .bind(by_item)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(q) = started {
        let withdrawn: Option<HumanItemRow> = sqlx::query_as(
            "update human_items set state = 'cancelled', answered_at = now(),
                    answer = jsonb_build_object('settled_elsewhere', 'the owner was answering Q-' || $2::text)
              where id = $1 and state = 'open' returning *",
        )
        .bind(by_item)
        .bind(q)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        if let Some(w) = withdrawn {
            human::retire_copies(
                o,
                vec![w],
                &format!("withdrawn: the owner is answering Q-{q}"),
            );
        }
        bail!(
            "the owner has started answering Q-{q}: Q-{by_item} is withdrawn. Wait for their \
             answers, then ask what is still open in a new questionnaire"
        );
    }
    let ids: Vec<i64> = sqlx::query_scalar(
        "update human_items set state = 'cancelled', answered_at = now(),
                answer = jsonb_build_object('settled_elsewhere', 'replaced by Q-' || $3::text)
          where task_id = $1 and kind = $2 and state = 'open' and id < $3
          returning id",
    )
    .bind(task_id)
    .bind(KIND)
    .bind(by_item)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if !ids.is_empty() {
        let rows: Vec<HumanItemRow> =
            sqlx::query_as("select * from human_items where id = any($1)")
                .bind(&ids)
                .fetch_all(&o.db)
                .await?;
        human::retire_copies(o, rows, &format!("replaced by Q-{by_item}"));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        payload(&json!({
            "title": "TrustCore v2",
            "intro": "From the meeting.",
            "sections": [
                {"title": "Data", "questions": [
                    {"text": "Keep raw payloads out?", "why": "privacy",
                     "options": ["Yes", "No", "Yes"], "recommended": 0},
                    {"question": "Which sources?", "options": [
                        {"label": "Guidelines"}, {"label": "Textbooks", "description": "older"}],
                     "multi": true, "recommended": "Guidelines"}
                ]},
                {"title": "", "questions": [
                    {"text": "Restore window?", "options": ["30 days", "60 days"]}
                ]}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn a_questionnaire_is_cleaned_and_bounded() {
        let p = sample();
        let qs = questions(&p);
        assert_eq!(qs.len(), 3);
        // A repeated option is dropped; the recommendation is kept by its place.
        assert_eq!(qs[0]["options"].as_array().unwrap().len(), 2);
        assert_eq!(qs[1]["recommended"], 0);
        assert_eq!(qs[1]["multi"], true);
        assert!(qs[2]["recommended"].is_null());
        // A flat list of questions is one untitled section.
        let flat =
            payload(&json!({"title": "t", "questions": [{"text": "q", "options": ["a", "b"]}]}))
                .unwrap();
        assert_eq!(questions(&flat).len(), 1);
        // One option is no question; a recommendation must be one of its options.
        assert!(
            payload(&json!({"title": "t", "questions": [{"text": "q", "options": ["a"]}]}))
                .is_err()
        );
        assert!(payload(&json!({"title": "t", "questions": [{"text": "q", "options": ["a", "b"], "recommended": 5}]})).is_err());
        assert!(payload(&json!({"questions": [{"text": "q", "options": ["a", "b"]}]})).is_err());
        let many: Vec<Value> = (0..=MAX_QUESTIONS)
            .map(|i| json!({"text": format!("q{i}"), "options": ["a", "b"]}))
            .collect();
        assert!(payload(&json!({"title": "t", "questions": many})).is_err());
    }

    #[test]
    fn answers_are_worded_and_checked() {
        let p = sample();
        let form = parse_form(&json!([
            {"picks": [0]},
            {"picks": [1, 0], "text": ""},
            {"picks": [], "text": "  45 days  "}
        ]))
        .unwrap();
        let r = resolve(&p, &form).unwrap();
        assert_eq!(r[0].answer, "Yes");
        assert!(r[0].recommended);
        assert_eq!(r[1].answer, "Guidelines, Textbooks");
        assert!(!r[1].recommended);
        assert_eq!(r[2].answer, "45 days");
        assert_eq!(r[2].option, None);
        // A pick with words: both, the pick first.
        let with =
            parse_form(&json!([{"picks": [1], "text": "for now"}, {"picks": [0]}, {"picks": [0]}]))
                .unwrap();
        assert_eq!(resolve(&p, &with).unwrap()[0].answer, "No — for now");
        // Every question answered, one option where one is asked for, real options only.
        assert!(resolve(&p, &form[..2]).is_err());
        let blank = parse_form(&json!([{"picks": []}, {"picks": [0]}, {"picks": [0]}])).unwrap();
        assert!(resolve(&p, &blank).is_err());
        let two = parse_form(&json!([{"picks": [0, 1]}, {"picks": [0]}, {"picks": [0]}])).unwrap();
        assert!(resolve(&p, &two).is_err());
        let gone = parse_form(&json!([{"picks": [4]}, {"picks": [0]}, {"picks": [0]}])).unwrap();
        assert!(resolve(&p, &gone).is_err());
    }

    #[test]
    fn accept_all_needs_a_recommendation_everywhere() {
        let p = sample();
        assert!(all_recommended(&p).is_err());
        let all = payload(&json!({"title": "t", "questions": [
            {"text": "a", "options": ["x", "y"], "recommended": 1},
            {"text": "b", "options": ["x", "y"], "recommended": "x"}
        ]}))
        .unwrap();
        let form = all_recommended(&all).unwrap();
        let r = resolve(&all, &form).unwrap();
        assert!(r.iter().all(|r| r.recommended));
        assert_eq!(r[0].answer, "y");
    }

    #[test]
    fn its_buttons_are_its_own() {
        assert!(is_button("qn|3|all"));
        assert!(!is_button("q|3|0"));
        assert!(!crate::human::is_pick_button("qn|3|s"));
    }
}
