//! Choices under the orchestrator's own messages (`fleet agent reply "…" --option A --option B`):
//! the owner taps one instead of typing, or, with `--multi`, ticks the ones that apply (⬜/✅,
//! redrawn on every tap) and presses Submit. What they picked reaches the brain as their message,
//! in General or the project's "needs you", with the brain's own message quoted so that a tap
//! long after it still reads in its context.
//!
//! A choice is answered once (its row claimed in one statement), after which its buttons go and
//! the message says what was picked. Typing an answer instead still works as ever: the buttons
//! are a shortcut, never the only way. The ticks live here, not in the buttons, which hold 64
//! bytes at most.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{
    Orchestrator,
    chat::{Button, From, Keyboard, Notify, clip, esc},
    model::BRAIN_TASK,
    tasks,
};

/// The most options a message offers: more do not fit a phone's screen.
pub const MAX_OPTIONS: usize = 8;

/// How long a choice can be answered by a tap; after that the owner writes instead.
const ANSWERABLE_DAYS: i64 = 7;

#[derive(Debug, Clone, sqlx::FromRow)]
struct ChoiceRow {
    id: i64,
    project: Option<String>,
    tg_msg: Option<i64>,
    html: String,
    options: sqlx::types::Json<Value>,
    multi: bool,
    picked: Vec<i32>,
    state: String,
    created_at: DateTime<Utc>,
}

impl ChoiceRow {
    fn labels(&self) -> Vec<String> {
        self.options
            .0
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The options as they are offered: trimmed, none empty, none twice, 2-8 of them (one is no
/// choice), each at most 200 characters (the button shows its start).
pub fn options(raw: Vec<String>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for o in raw {
        let o = clip(o.trim(), 200);
        if !o.is_empty() && !out.contains(&o) {
            out.push(o);
        }
    }
    ensure!(
        (2..=MAX_OPTIONS).contains(&out.len()),
        "a message with choices needs 2-{MAX_OPTIONS} different options, one --option each"
    );
    Ok(out)
}

/// Rows of boxes to tick, then Submit (with how many are ticked): a pick-several question's
/// buttons, here and on an agent's card (`human`). `toggle` is a box's callback data, `submit`
/// the Submit button's.
pub fn tick_rows<S: AsRef<str>>(
    labels: &[S],
    picked: &[i32],
    toggle: impl Fn(usize) -> String,
    submit: String,
) -> Keyboard {
    let mut kb: Keyboard = labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let on = i32::try_from(i).is_ok_and(|i| picked.contains(&i));
            vec![Button::callback(
                format!(
                    "{} {}",
                    if on { "✅" } else { "⬜" },
                    clip(label.as_ref(), 56)
                ),
                toggle(i),
            )]
        })
        .collect();
    let ticked = labels
        .iter()
        .enumerate()
        .filter(|(i, _)| i32::try_from(*i).is_ok_and(|i| picked.contains(&i)))
        .count();
    kb.push(vec![Button::callback(
        if ticked == 0 {
            "Submit".to_owned()
        } else {
            format!("Submit ({ticked})")
        },
        submit,
    )]);
    kb
}

/// A choice's buttons: one per option, which answers at once, or boxes to tick and Submit.
fn keyboard(row: &ChoiceRow) -> Keyboard {
    let labels = row.labels();
    if row.multi {
        return tick_rows(
            &labels,
            &row.picked,
            |i| format!("oc|{}|{i}", row.id),
            format!("oc|{}|s", row.id),
        );
    }
    labels
        .iter()
        .enumerate()
        .map(|(i, l)| vec![Button::callback(clip(l, 60), format!("oc|{}|{i}", row.id))])
        .collect()
}

/// Posts the brain's message with its choices (`reply_owner` with `options`), in General
/// (`topic` none) or a project's "needs you". Returns the choice's id.
pub async fn send(
    o: &Arc<Orchestrator>,
    topic: Option<i64>,
    project: Option<&str>,
    text: &str,
    options: Vec<String>,
    multi: bool,
) -> Result<i64> {
    let options = self::options(options)?;
    let hint = if multi {
        "\n\n<i>Tick every one that applies, then Submit; or just write your answer.</i>"
    } else {
        ""
    };
    let html = format!("{}{hint}", esc(&clip(text, 3400)));
    let row: ChoiceRow = sqlx::query_as(
        "insert into owner_choices (project, html, options, multi) values ($1, $2, $3, $4)
         returning *",
    )
    .bind(project)
    .bind(&html)
    .bind(json!(options))
    .bind(multi)
    .fetch_one(&o.db)
    .await?;
    let sent = o
        .chat
        .send(
            From::Orchestrator,
            topic,
            &html,
            keyboard(&row),
            None,
            Notify::Sound,
        )
        .await;
    match sent {
        Ok(msg) => {
            sqlx::query("update owner_choices set tg_msg = $2 where id = $1")
                .bind(row.id)
                .bind(msg)
                .execute(&o.db)
                .await?;
            Ok(row.id)
        }
        Err(e) => {
            let _ = sqlx::query("update owner_choices set state = 'failed' where id = $1")
                .bind(row.id)
                .execute(&o.db)
                .await;
            Err(e)
        }
    }
}

/// What a choice's buttons start with. Never `c|`, which is a triage card's (`triage`): a prefix
/// no release has used, so an older one answers "unknown button" rather than pressing something
/// else.
const PREFIX: &str = "oc|";

/// A press on one of a choice's buttons: `oc|<id>|<n>` (an option) or `oc|<id>|s` (Submit).
pub fn is_button(data: &str) -> bool {
    data.starts_with(PREFIX)
}

/// The owner's press: a tap answers a one-tap choice; on a pick-several one it ticks or unticks
/// (and redraws the boxes), and Submit answers with what is ticked. Returns what the owner is
/// shown, in a line.
pub async fn button(o: &Arc<Orchestrator>, data: &str, pressed: Option<i64>) -> Result<String> {
    let mut parts = data.splitn(3, '|');
    parts.next();
    let id: i64 = parts
        .next()
        .unwrap_or_default()
        .parse()
        .context("bad button")?;
    let action = parts.next().unwrap_or_default();
    let row: ChoiceRow = sqlx::query_as("select * from owner_choices where id = $1")
        .bind(id)
        .fetch_optional(&o.db)
        .await?
        .context("this choice is gone")?;
    if row.state != "open" {
        return Ok(closed(&row.state).into());
    }
    if Utc::now() - row.created_at > chrono::Duration::days(ANSWERABLE_DAYS) {
        sqlx::query("update owner_choices set state = 'expired' where id = $1 and state = 'open'")
            .bind(id)
            .execute(&o.db)
            .await?;
        if let Some(m) = row.tg_msg.or(pressed) {
            let _ = o.chat.edit_keyboard(From::Orchestrator, m, vec![]).await;
        }
        return Ok("Too old to answer by a tap: write your answer instead.".into());
    }
    let labels = row.labels();
    let pick: Option<i32> = match action {
        "s" => None,
        n => Some(
            n.parse::<i32>()
                .ok()
                .filter(|n| usize::try_from(*n).is_ok_and(|n| n < labels.len()))
                .context("no such option")?,
        ),
    };
    let claimed: Option<ChoiceRow> = match (row.multi, pick) {
        // A tick: toggled in one statement, so two quick taps never lose one another.
        (true, Some(n)) => {
            let ticked: Option<ChoiceRow> = sqlx::query_as(
                "update owner_choices
                    set picked = case when $2 = any(picked) then array_remove(picked, $2)
                                      else array_append(picked, $2) end
                  where id = $1 and state = 'open' returning *",
            )
            .bind(id)
            .bind(n)
            .fetch_optional(&o.db)
            .await?;
            let Some(ticked) = ticked else {
                return Ok("Already answered.".into());
            };
            // The tick is kept whatever Telegram says: a redraw that fails only leaves the boxes
            // behind, and Submit reads the ticks from here.
            if let Some(m) = ticked.tg_msg.or(pressed)
                && let Err(e) = o
                    .chat
                    .edit_keyboard(From::Orchestrator, m, keyboard(&ticked))
                    .await
            {
                tracing::warn!("redrawing choice {id}'s boxes failed: {e:#}");
            }
            return Ok(if ticked.picked.contains(&n) {
                "Ticked"
            } else {
                "Unticked"
            }
            .into());
        }
        (true, None) => {
            sqlx::query_as(
                "update owner_choices set state = 'answered', answered_at = now()
                  where id = $1 and state = 'open' and cardinality(picked) > 0 returning *",
            )
            .bind(id)
            .fetch_optional(&o.db)
            .await?
        }
        (false, Some(n)) => sqlx::query_as(
            "update owner_choices set state = 'answered', answered_at = now(), picked = array[$2]
                  where id = $1 and state = 'open' returning *",
        )
        .bind(id)
        .bind(n)
        .fetch_optional(&o.db)
        .await?,
        (false, None) => bail!("bad button"),
    };
    let Some(row) = claimed else {
        // Not claimed: answered meanwhile, or a Submit with nothing ticked.
        let state: Option<String> =
            sqlx::query_scalar("select state from owner_choices where id = $1")
                .bind(id)
                .fetch_optional(&o.db)
                .await?;
        return Ok(match state.as_deref() {
            Some("open") => "Tick at least one first, or just write your answer.".into(),
            Some(s) => closed(s).into(),
            None => "This choice is gone.".into(),
        });
    };
    let mut picked: Vec<usize> = row
        .picked
        .iter()
        .filter_map(|i| usize::try_from(*i).ok())
        .filter(|i| *i < labels.len())
        .collect();
    picked.sort_unstable();
    picked.dedup();
    let chosen: Vec<&str> = picked.iter().map(|i| labels[*i].as_str()).collect();
    let quoted = chosen
        .iter()
        .map(|l| format!("“{l}”"))
        .collect::<Vec<_>>()
        .join(", ");
    // Claimed, so a second tap cannot send it again; a pick that cannot reach the brain is opened
    // again (its buttons kept, and ticks kept), so that the owner's next tap is not lost.
    if let Err(e) = deliver(o, &row, &quoted).await {
        sqlx::query(
            "update owner_choices set state = 'open', answered_at = null
              where id = $1 and state = 'answered'",
        )
        .bind(id)
        .execute(&o.db)
        .await?;
        return Err(e.context("not passed on; tap again"));
    }
    // The message keeps its words and says what was picked, first, so that cutting a long
    // message to Telegram's limit cuts its end and never the pick; its buttons go. The message
    // pressed stands in for one whose id was not stored yet (a tap right after it was posted).
    if let Some(m) = row.tg_msg.or(pressed) {
        let shown = format!(
            "✔ <i>You picked:</i> {}\n\n{}",
            esc(&clip(&quoted, 1500)),
            row.html
        );
        let _ = o.chat.edit(From::Orchestrator, m, &shown, vec![]).await;
    }
    o.audit(
        "owner",
        "choice.answer",
        json!({"choice": id, "picked": chosen}),
    )
    .await;
    Ok(format!("Sent: {}", clip(&quoted, 150)))
}

/// What the owner is told when they tap a choice that no longer takes taps.
fn closed(state: &str) -> &'static str {
    match state {
        "answered" => "Already answered.",
        "expired" => "Too old to answer by a tap: write your answer instead.",
        _ => "This choice is closed: write your answer instead.",
    }
}

/// What was picked, to the brain as the owner's message, where the choice was posted. Not one of
/// the owner's requests (`record_owner_request`, what habits reflect on): it answers the brain's
/// own question, in the brain's words.
async fn deliver(o: &Arc<Orchestrator>, row: &ChoiceRow, quoted: &str) -> Result<()> {
    // The brain's own message, as it wrote it (its words, so not framed as anyone else's).
    let asked = crate::chat::unhtml(&row.html);
    let asked = clip(asked.trim(), 400);
    let text = match &row.project {
        None => format!(
            "[Message from the owner, by tapping on your message with choices] Picked {quoted}\n\
             (Your message was: {})",
            tasks::untrusted(&asked, 400)
        ),
        Some(slug) => format!(
            "[Message from the owner in {slug} · needs you, by tapping on your message with \
             choices] Picked {quoted}\n(Your message was: {})\n(Answer there: `fleet agent reply \
             --project {slug} ...`.)",
            tasks::untrusted(&asked, 400)
        ),
    };
    let topic = match &row.project {
        Some(slug) => Some(tasks::needs_you(o, slug).await?),
        None => None,
    };
    if let Some(m) = row.tg_msg {
        o.show_working(m, From::Orchestrator, topic, BRAIN_TASK);
    }
    let delivered =
        tasks::to_brain_as(o, text, tasks::Origin::Owner(format!("Picked {quoted}"))).await;
    if !matches!(delivered, Ok(tasks::Delivered::ToRun)) {
        o.stop_working(BRAIN_TASK);
    }
    delivered.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_cleaned_and_bounded() {
        assert_eq!(
            options(vec![" Yes ".into(), "No".into(), "Yes".into(), "".into()]).unwrap(),
            vec!["Yes", "No"]
        );
        assert!(options(vec!["Only one".into()]).is_err());
        assert!(options((0..9).map(|i| format!("o{i}")).collect()).is_err());
    }

    #[test]
    fn ticks_show_and_submit_counts() {
        let kb = tick_rows(
            &["A", "B", "C"],
            &[2, 0],
            |i| format!("oc|7|{i}"),
            "oc|7|s".into(),
        );
        let texts: Vec<&str> = kb.iter().map(|r| r[0].text.as_str()).collect();
        assert_eq!(texts, vec!["✅ A", "⬜ B", "✅ C", "Submit (2)"]);
        assert_eq!(kb[1][0].data.as_deref(), Some("oc|7|1"));
        assert_eq!(kb[3][0].data.as_deref(), Some("oc|7|s"));
        // A stale index (an option that is not there) is not counted.
        let kb = tick_rows(&["A"], &[5], |i| format!("{i}"), "s".into());
        assert_eq!(kb[1][0].text, "Submit");
    }
}
