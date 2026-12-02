//! Telegram: the [`Chat`] implementation and the update loops that turn the owner's messages
//! and button presses into orchestrator actions.

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use async_trait::async_trait;
use fleet_telegram::{
    Bot, InlineKeyboardButton, InlineKeyboardMarkup, KeyboardButton, Message, ParseMode,
    ReplyKeyboardMarkup, SendMessage, Throttled, Update,
};
use tokio::sync::RwLock;

use crate::{
    chat::{Chat, Deleted, From, Keyboard, Notify, clip, esc},
    core::Orchestrator,
    human::{self, Answer},
    model::{BRAIN_TASK, TaskRow},
    tasks,
};

pub struct TelegramChat {
    chat_id: i64,
    /// The owner's own user id, for the one thing that cannot happen in the forum group: the
    /// managed-bot button, which Telegram allows in a private chat only.
    owner_id: i64,
    /// Bot API base URL when not api.telegram.org (a self-hosted Bot API server).
    api_url: Option<String>,
    orchestrator: Throttled,
    bots: RwLock<HashMap<i64, Throttled>>,
    /// Agent bots Telegram would not let write to the group (see [`ShutOut`]).
    shut_out: std::sync::Mutex<ShutOut>,
}

/// Why Telegram takes nothing from an agent bot in the group, whatever is sent.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Refusal {
    /// It is not a member, was removed, or may not send there.
    NotInGroup,
    /// Its token was revoked (the bot deleted, or its token replaced in BotFather).
    BadToken,
}

/// The refusal in `e`, if it is one; `None` for an ordinary failure, which is the caller's to
/// report or retry and is never handed to another bot (a timeout may have delivered it).
fn refused(e: &fleet_telegram::TgError) -> Option<Refusal> {
    match e {
        _ if e.is_not_in_chat() => Some(Refusal::NotInGroup),
        fleet_telegram::TgError::Api { code: 401, .. } => Some(Refusal::BadToken),
        _ => None,
    }
}

/// How long an agent bot Telegram shut out of the group is left alone before it is tried again.
/// Its agent speaks as the orchestrator meanwhile, so all a retry costs is one refused call.
const SHUT_OUT_RETRY: Duration = Duration::from_secs(30 * 60);
/// How often the owner is told about the same bot.
const SHUT_OUT_RETELL: Duration = Duration::from_secs(24 * 60 * 60);

/// Agent bots that may not write to the group, by the fleet's bot id: when to try each again, and
/// when the owner was last told. A bot the owner created through the managed-bot button is in no
/// group until they add it, and everything it sends there fails ("chat not found"): its agent's
/// questions, plans, posts and checklist would all be lost. In memory: a restart only tries
/// every bot once more.
#[derive(Default)]
struct ShutOut {
    until: HashMap<i64, tokio::time::Instant>,
    told: HashMap<i64, tokio::time::Instant>,
}

impl TelegramChat {
    pub fn new(orchestrator: Bot, chat_id: i64, owner_id: i64, api_url: Option<String>) -> Self {
        Self {
            chat_id,
            owner_id,
            api_url,
            orchestrator: Throttled::new(orchestrator),
            bots: RwLock::new(HashMap::new()),
            shut_out: Default::default(),
        }
    }

    fn bot(&self, token: &str) -> Result<Bot> {
        Ok(match &self.api_url {
            Some(url) => Bot::with_base_url(token, url.clone())?,
            None => Bot::new(token)?,
        })
    }

    /// The agent's own bot, when `from` names one that is loaded and not shut out of the group.
    /// `None` means the message goes out as the orchestrator.
    async fn agent_bot(&self, from: From) -> Option<(i64, Throttled)> {
        let From::Bot(id) = from else { return None };
        let now = tokio::time::Instant::now();
        if self
            .shut_out
            .lock()
            .unwrap()
            .until
            .get(&id)
            .is_some_and(|t| now < *t)
        {
            return None;
        }
        Some((id, self.bots.read().await.get(&id)?.clone()))
    }

    /// Telegram refused agent bot `id` for good (see [`refused`]): leave it alone for a while (its
    /// agent speaks as the orchestrator), and tell the owner, at most once a day per bot, the one
    /// thing that fixes it. Silent: only they can act on it, and not urgently, since nothing is
    /// lost meanwhile.
    async fn shut_out(&self, id: i64, bot: &Throttled, e: &fleet_telegram::TgError) {
        let now = tokio::time::Instant::now();
        let tell = {
            let mut s = self.shut_out.lock().unwrap();
            s.until.insert(id, now + SHUT_OUT_RETRY);
            let due = s
                .told
                .get(&id)
                .is_none_or(|t| now.duration_since(*t) >= SHUT_OUT_RETELL);
            if due {
                s.told.insert(id, now);
            }
            due
        };
        tracing::warn!(
            bot = id,
            "an agent bot may not write to the group ({e}); its agent speaks as the orchestrator"
        );
        if !tell {
            return;
        }
        let name = match bot.bot().get_me().await {
            Ok(me) => me.username.map(|u| format!("@{u}")),
            Err(_) => None,
        }
        .unwrap_or_else(|| format!("agent bot {id}"));
        let fix = match refused(e) {
            Some(Refusal::BadToken) => format!(
                "Its token no longer works: give {} a new token on the Agents page, or remove it.",
                esc(&name)
            ),
            _ => format!(
                "Add {} to the group as an admin and its agent speaks for itself again.",
                esc(&name)
            ),
        };
        let html = format!(
            "⚠️ <b>{}</b> cannot post in this group (Telegram says: {}), so the orchestrator \
             speaks for its agent. {fix}",
            esc(&name),
            esc(&clip(&e.to_string(), 200)),
        );
        let msg = SendMessage::new(self.chat_id, html).html().silent();
        if let Err(e) = self.orchestrator.send_message(&msg).await {
            tracing::warn!("telling the owner that {name} is shut out failed: {e:#}");
        }
    }

    /// Bots whose button presses must be polled (agent bots; the orchestrator polls itself).
    pub async fn agent_bots(&self) -> Vec<(i64, Bot)> {
        self.bots
            .read()
            .await
            .iter()
            .map(|(id, t)| (*id, t.bot().clone()))
            .collect()
    }
}

fn markup(kb: &Keyboard) -> Option<InlineKeyboardMarkup> {
    if kb.is_empty() {
        return None;
    }
    let mut m = InlineKeyboardMarkup::new();
    for row in kb {
        let buttons = row
            .iter()
            .map(|b| match (&b.data, &b.url) {
                (Some(d), _) => InlineKeyboardButton::callback(b.text.clone(), d.clone()),
                (None, Some(u)) => InlineKeyboardButton::url(b.text.clone(), u.clone()),
                (None, None) => InlineKeyboardButton::callback(b.text.clone(), "noop"),
            })
            .collect();
        m = m.row(buttons);
    }
    Some(m)
}

fn limit(html: &str) -> String {
    fleet_telegram::html::truncate_html(html, fleet_telegram::MAX_MESSAGE_LEN)
}

#[async_trait]
impl Chat for TelegramChat {
    async fn create_topic(&self, name: &str) -> Result<i64> {
        Ok(self
            .orchestrator
            .create_forum_topic(self.chat_id, &clip(name, 120))
            .await?
            .message_thread_id)
    }
    async fn rename_topic(&self, topic: i64, name: &str) -> Result<()> {
        Ok(self
            .orchestrator
            .edit_forum_topic(self.chat_id, topic, &clip(name, 120))
            .await?)
    }
    async fn close_topic(&self, topic: i64) -> Result<()> {
        Ok(self
            .orchestrator
            .bot()
            .close_forum_topic(self.chat_id, topic)
            .await?)
    }
    async fn reopen_topic(&self, topic: i64) -> Result<()> {
        Ok(self
            .orchestrator
            .bot()
            .reopen_forum_topic(self.chat_id, topic)
            .await?)
    }
    async fn delete_message(&self, message_id: i64) -> Result<()> {
        Ok(self
            .orchestrator
            .bot()
            .delete_message(self.chat_id, message_id)
            .await?)
    }
    async fn delete_topic(&self, topic: i64) -> Result<Deleted> {
        match self
            .orchestrator
            .bot()
            .delete_forum_topic(self.chat_id, topic)
            .await
        {
            // A topic that is already gone is the state we wanted.
            Ok(()) => Ok(Deleted::Gone),
            Err(e) if e.is_thread_gone() => Ok(Deleted::Gone),
            Err(e) if e.is_missing_rights() => Ok(Deleted::NotAllowed),
            Err(e) => Err(e.into()),
        }
    }
    async fn send(
        &self,
        from: From,
        topic: Option<i64>,
        html: &str,
        keyboard: Keyboard,
        reply_to: Option<i64>,
        notify: Notify,
    ) -> Result<i64> {
        let mut msg = SendMessage::new(self.chat_id, limit(html)).html();
        if let Some(t) = topic {
            msg = msg.thread(t);
        }
        if notify == Notify::Silent {
            msg = msg.silent();
        }
        if let Some(m) = markup(&keyboard) {
            msg = msg.keyboard(m);
        }
        if let Some(r) = reply_to {
            msg = msg.reply_to(r);
        }
        // An agent's bot that may not write here hands its message to the orchestrator, so a
        // question, plan or post is never lost to a bot nobody added to the group.
        if let Some((id, bot)) = self.agent_bot(from).await {
            match bot.send_message(&msg).await {
                Ok(m) => return Ok(m.message_id),
                Err(e) if refused(&e).is_some() => self.shut_out(id, &bot, &e).await,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self.orchestrator.send_message(&msg).await?.message_id)
    }
    // Through the orchestrator bot's rate limiter like any call to the group: it waits for room
    // and retries on 429s. The caller runs it in the background and only logs a failure.
    async fn react(&self, message_id: i64, emoji: &str) -> Result<()> {
        let bot = self.orchestrator.bot().clone();
        Ok(self
            .orchestrator
            .run(self.chat_id, || {
                bot.set_message_reaction(self.chat_id, message_id, emoji)
            })
            .await?)
    }
    // A hint renewed every few seconds: it only takes room under the sending bot's rate limit
    // that is free right now (real messages come first), and backs off when Telegram asks to.
    async fn typing(&self, from: From, topic: Option<i64>) -> Result<()> {
        let agent = self.agent_bot(from).await;
        let sender = match &agent {
            Some((_, bot)) => bot.clone(),
            None => self.orchestrator.clone(),
        };
        let limiter = sender.limiter(self.chat_id);
        if !limiter.try_acquire() {
            return Ok(());
        }
        match sender
            .bot()
            .send_chat_action(self.chat_id, topic, "typing")
            .await
        {
            Err(fleet_telegram::TgError::RetryAfter(secs)) => {
                limiter.block_for(Duration::from_secs(secs)).await;
                Ok(())
            }
            // The first sign of a bot nobody added to the group is often its "typing…", which
            // comes before anything it says: the messages that follow go out as the orchestrator.
            Err(e) if refused(&e).is_some() => match &agent {
                Some((id, bot)) => {
                    self.shut_out(*id, bot, &e).await;
                    Ok(())
                }
                None => Err(e.into()),
            },
            other => Ok(other?),
        }
    }
    async fn edit(
        &self,
        from: From,
        message_id: i64,
        html: &str,
        keyboard: Keyboard,
    ) -> Result<()> {
        let m = markup(&keyboard);
        let html = limit(html);
        // The agent's message may have gone out as the orchestrator (its bot was shut out when
        // it was sent), and only the bot that sent a message may edit it. So when the agent's
        // bot cannot edit it, whatever Telegram's words for that, the orchestrator tries; a
        // message that is really gone fails the same way for it. An edit is idempotent, so
        // trying twice cannot say anything twice.
        if let Some((id, bot)) = self.agent_bot(from).await {
            match bot
                .edit_message_text(
                    self.chat_id,
                    message_id,
                    &html,
                    Some(ParseMode::Html),
                    m.as_ref(),
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(e) if refused(&e).is_some() => self.shut_out(id, &bot, &e).await,
                Err(fleet_telegram::TgError::Api { code: 400, .. }) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self
            .orchestrator
            .edit_message_text(
                self.chat_id,
                message_id,
                &html,
                Some(ParseMode::Html),
                m.as_ref(),
            )
            .await?)
    }
    async fn send_file(
        &self,
        from: From,
        topic: Option<i64>,
        name: &str,
        bytes: Vec<u8>,
        caption: &str,
    ) -> Result<i64> {
        let caption =
            fleet_telegram::html::truncate_for_message(caption, fleet_telegram::MAX_CAPTION_LEN);
        if let Some((id, bot)) = self.agent_bot(from).await {
            match bot
                .send_document(self.chat_id, topic, name, bytes.clone(), Some(&caption))
                .await
            {
                Ok(m) => return Ok(m.message_id),
                Err(e) if refused(&e).is_some() => self.shut_out(id, &bot, &e).await,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self
            .orchestrator
            .send_document(self.chat_id, topic, name, bytes, Some(&caption))
            .await?
            .message_id)
    }
    async fn inspect_bot(&self, token: &str) -> Result<(i64, String)> {
        let me = self
            .bot(token)?
            .get_me()
            .await
            .context("Telegram rejected this bot token")?;
        Ok((me.id, me.username.unwrap_or_default()))
    }
    async fn add_bot(&self, bot_id: i64, token: &str) -> Result<()> {
        self.bots
            .write()
            .await
            .insert(bot_id, Throttled::new(self.bot(token)?));
        // A bot given again (a new token, or the owner adding it once more after putting it in
        // the group) is tried at once rather than after its wait.
        self.shut_out.lock().unwrap().until.remove(&bot_id);
        Ok(())
    }
    async fn set_bot_profile(&self, bot_id: i64, name: &str, description: &str) -> Result<()> {
        let bot = self
            .bots
            .read()
            .await
            .get(&bot_id)
            .map(|t| t.bot().clone())
            .context("bot not loaded")?;
        bot.set_my_name(name).await?;
        bot.set_my_description(description).await?;
        bot.set_my_short_description(&clip(description, 120))
            .await?;
        Ok(())
    }
    async fn request_bot(&self, name: &str, username: &str) -> Result<()> {
        // A reply keyboard in the owner's private chat: `request_managed_bot` is refused in
        // groups, so this is the one message the fleet does not send into its forum.
        let text = format!(
            "The fleet needs one more agent bot, so {} can work while the others are busy.\n\n\
             Tap below and Telegram will create it — name and username are filled in, and I get \
             the token myself. Nothing to copy.",
            esc(name)
        );
        let msg = SendMessage::new(self.owner_id, text).html().reply_keyboard(
            ReplyKeyboardMarkup::one_button(KeyboardButton::request_managed_bot(
                "🤖 Create the bot",
                1,
                name,
                username,
            )),
        );
        self.orchestrator.send_message(&msg).await?;
        Ok(())
    }
    async fn remove_bot(&self, bot_id: i64) {
        self.bots.write().await.remove(&bot_id);
        let mut s = self.shut_out.lock().unwrap();
        s.until.remove(&bot_id);
        s.told.remove(&bot_id);
    }
}

/// Long-polls the orchestrator bot forever.
pub async fn run_updates(o: Arc<Orchestrator>, bot: Bot, chat_id: i64) {
    let key = "tg_offset";
    let mut offset: Option<i64> =
        sqlx::query_scalar::<_, serde_json::Value>("select value from kv where key = $1")
            .bind(key)
            .fetch_optional(&o.db)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_i64());
    // `managed_bot` has to be named: Telegram sends every kind only for an *empty*
    // allowed_updates, and this list is not empty. An older Bot API server — which
    // `TELEGRAM_API_URL` is there to allow — rejects a value it does not know, and that would
    // fail every poll rather than just this feature, so the first rejection drops it for good
    // and the fleet carries on without the one-tap bot flow.
    const WITH_BOTS: &[&str] = &["message", "callback_query", "managed_bot"];
    const PLAIN: &[&str] = &["message", "callback_query"];
    let mut kinds = WITH_BOTS;
    loop {
        match bot.get_updates(offset, 50, kinds).await {
            Ok(updates) => {
                crate::integrations::report("telegram", "connected", None);
                for u in updates {
                    offset = Some(u.update_id + 1);
                    handle_update(&o, &bot, chat_id, u).await;
                }
                if let Some(off) = offset {
                    let _ = sqlx::query("insert into kv (key, value) values ($1, $2) on conflict (key) do update set value = $2")
                        .bind(key)
                        .bind(serde_json::json!(off))
                        .execute(&o.db)
                        .await;
                }
            }
            Err(e) => {
                // Only a 400 means the request itself was wrong; a 409 (another poller) or a
                // network error says nothing about whether the server knows `managed_bot`.
                if kinds == WITH_BOTS
                    && matches!(&e, fleet_telegram::TgError::Api { code: 400, .. })
                {
                    tracing::warn!(
                        "this Bot API server does not accept the `managed_bot` update ({e}); \
                         polling without it, so a new agent bot has to be added by hand"
                    );
                    kinds = PLAIN;
                    continue;
                }
                tracing::warn!("telegram getUpdates failed: {e}");
                crate::integrations::report("telegram", "error", Some(e.to_string()));
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

/// Polls agent bots for button presses on the messages they sent. Bots added later are picked
/// up on the next round.
pub async fn run_agent_bot_callbacks(o: Arc<Orchestrator>, chat: Arc<TelegramChat>, chat_id: i64) {
    let mut running: HashMap<i64, tokio::task::JoinHandle<()>> = HashMap::new();
    loop {
        let bots = chat.agent_bots().await;
        // Bots removed from the pool stop being polled with their (deleted) token.
        running.retain(|id, h| {
            let keep = bots.iter().any(|(b, _)| b == id);
            if !keep {
                h.abort();
            }
            keep
        });
        for (id, bot) in bots {
            if running.get(&id).is_some_and(|h| !h.is_finished()) {
                continue;
            }
            let o = o.clone();
            running.insert(
                id,
                tokio::spawn(async move {
                    let mut offset = None;
                    loop {
                        match bot.get_updates(offset, 50, &["callback_query"]).await {
                            Ok(updates) => {
                                for u in updates {
                                    offset = Some(u.update_id + 1);
                                    // Only button presses. allowed_updates does not drop updates
                                    // queued before it took effect, and agent bots that are group
                                    // admins receive every group message: handling those here
                                    // would run the owner's commands once per agent bot.
                                    if u.callback_query.is_some() {
                                        handle_update(&o, &bot, chat_id, u).await;
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::debug!("agent bot {id} getUpdates failed: {e}");
                                tokio::time::sleep(Duration::from_secs(10)).await;
                            }
                        }
                    }
                }),
            );
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

async fn handle_update(o: &Arc<Orchestrator>, bot: &Bot, chat_id: i64, u: Update) {
    if let Some(mb) = u.managed_bot {
        // Only the owner's own bots: the update names who created it, and nobody else may add to
        // the fleet's pool.
        if mb.user.id != o.cfg.owner_id {
            tracing::warn!("ignoring a managed bot created by {}", mb.user.id);
            return;
        }
        // The token goes straight from Telegram into the vault; it is never logged and never
        // shown, not even to the owner who caused it to exist.
        let taken = match bot.get_managed_bot_token(mb.bot.id).await {
            Ok(token) => crate::admin::adopt_managed_bot(o, mb.bot.id, &token).await,
            Err(e) => Err(anyhow::anyhow!("Telegram would not give me its token: {e}")),
        };
        let reply = match taken {
            Ok(said) => said,
            Err(e) => {
                // The owner has really made a bot, and it is now in their account counting
                // against Telegram's cap on how many they may own. Releasing today's ask lets
                // the fleet offer again rather than leave them with a bot it never took, and
                // the message says the one thing they can do with it in the meantime.
                crate::tasks::release_bot_ask(o).await;
                tracing::warn!("adopting managed bot {} failed: {e:#}", mb.bot.id);
                format!(
                    "@{} was created but I could not take it into the pool: {e:#}\n\nIt is yours \
                     either way. Either wait for me to offer again, or get its token from \
                     @BotFather and paste it on the Agents page.",
                    mb.bot.username.as_deref().unwrap_or("the new bot")
                )
            }
        };
        let _ = o
            .chat
            .send(
                From::Orchestrator,
                None,
                &esc(&reply),
                vec![],
                None,
                Notify::Silent,
            )
            .await;
        return;
    }
    if let Some(cb) = u.callback_query {
        if cb.from.id != o.cfg.owner_id {
            let _ = bot
                .answer_callback_query(&cb.id, Some("Only the fleet owner can answer."))
                .await;
            return;
        }
        // An option of a card triage composed (see `triage`): the owner's press.
        if let Some(data) = cb
            .data
            .as_deref()
            .filter(|d| crate::triage::is_card_button(d))
        {
            let reply = crate::triage::press(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        // Undo on a standing rule the brain recorded (see `agent_rules`).
        if let Some(data) = cb
            .data
            .as_deref()
            .filter(|d| crate::agent_rules::is_button(d))
        {
            let reply = crate::agent_rules::button(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        // Todo and rule buttons in the Inbox are the secretary's; a workflow's control card is
        // its own; the rest answer human items.
        if let Some(data) = cb
            .data
            .as_deref()
            .filter(|d| crate::secretary::is_button(d))
        {
            let reply = crate::secretary::button(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        if let Some(data) = cb
            .data
            .as_deref()
            .filter(|d| crate::workflows::is_button(d))
        {
            let reply = crate::workflows::button(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        // A retrospective's proposal: make it a task, or dismiss it.
        if let Some(data) = cb.data.as_deref().filter(|d| crate::retro::is_button(d)) {
            let reply = crate::retro::button(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        // Taking back something a habit did, or paused it, must always work.
        if let Some(data) = cb.data.as_deref().filter(|d| crate::habits::is_button(d)) {
            let reply = crate::habits::button(o, data)
                .await
                .unwrap_or_else(|e| format!("Failed: {e:#}"));
            let _ = bot
                .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
                .await;
            return;
        }
        let reply = match cb.data.as_deref().map(callback) {
            Some(f) => match f {
                Ok((id, ans)) => human::answer(o, id, ans, human::By::Owner)
                    .await
                    .unwrap_or_else(|e| format!("Failed: {e:#}")),
                Err(e) => format!("{e:#}"),
            },
            None => "Nothing to do.".into(),
        };
        let _ = bot
            .answer_callback_query(&cb.id, Some(&clip(&reply, 190)))
            .await;
        return;
    }
    let Some(msg) = u.message else { return };
    if msg.chat.id != chat_id || msg.from.as_ref().map(|f| f.id) != Some(o.cfg.owner_id) {
        return;
    }
    if let Err(e) = owner_message(o, &msg).await {
        tracing::warn!("handling owner message failed: {e:#}");
        let _ = o
            .chat
            .send(
                From::Orchestrator,
                msg.topic_id(),
                &format!("⚠️ {}", esc(&format!("{e:#}"))),
                vec![],
                Some(msg.message_id),
                Notify::Sound,
            )
            .await;
    }
}

/// `kind|item|choice` from our own buttons.
fn callback(data: &str) -> Result<(i64, Answer)> {
    let mut parts = data.splitn(3, '|');
    let (kind, id, choice) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let id: i64 = id.parse().context("bad button")?;
    let ans = match (kind, choice) {
        ("h" | "q", n) => Answer::Choice(n.parse().context("bad option")?),
        ("p", _) => Answer::Approve,
        ("a", "y") => Answer::Allow,
        ("a", _) => Answer::Deny,
        ("x", "y") => Answer::Accept,
        // A reply draft is edited by replying to its card; the button says how.
        ("e", _) => anyhow::bail!(
            "Reply to the draft with the new text: it replaces the draft as you write it."
        ),
        ("x", _) => Answer::Dismiss,
        _ => anyhow::bail!("unknown button"),
    };
    Ok((id, ans))
}

pub(crate) async fn owner_message(o: &Arc<Orchestrator>, msg: &Message) -> Result<()> {
    let Some(text) = msg
        .text_or_caption()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Ok(());
    };
    let topic = msg.topic_id();
    if text.starts_with('/') {
        return command(o, msg, topic, text).await;
    }
    // A reply to a card triage composed answers it (see `triage::card_reply`).
    if let Some(reply) = &msg.reply_to_message
        && let Some(card) = crate::triage::card_by_message(o, reply.message_id).await?
    {
        let res = crate::triage::card_reply(o, &card, text).await?;
        o.chat
            .send(
                From::Orchestrator,
                topic,
                &esc(&res),
                vec![],
                Some(msg.message_id),
                Notify::Silent,
            )
            .await?;
        return Ok(());
    }
    // A reply to a question answers it, wherever it is.
    if let Some(reply) = &msg.reply_to_message
        && let Some(item) = human::by_message(o, reply.message_id).await?
    {
        let ans = match item.kind.as_str() {
            "plan" => Answer::Revise(text.to_owned()),
            _ => Answer::Text(text.to_owned()),
        };
        let res = human::answer(o, item.id, ans, human::By::Owner).await?;
        o.chat
            .send(
                From::Orchestrator,
                topic,
                &esc(&res),
                vec![],
                Some(msg.message_id),
                // The owner just acted; the confirmation needs no sound.
                Notify::Silent,
            )
            .await?;
        return Ok(());
    }
    // The owner sees at once that the message arrived (a reaction) and that work is going on
    // ("typing…" until the agent's turn ends). Fire and forget: delivery never waits for it.
    // In a task topic "typing…" comes from the agent who is working, not the orchestrator.
    let needs_you = match topic {
        Some(t) => needs_you_project(o, t).await?,
        None => None,
    };
    let (task_id, delivered) = match topic {
        None => {
            o.show_working(msg.message_id, From::Orchestrator, None, BRAIN_TASK);
            // Kept as what the owner asked for, apart from the transcript's own lines: it is
            // what `habits` reflects on to notice a request becoming a routine.
            o.record_owner_request(text).await;
            (
                BRAIN_TASK.to_owned(),
                tasks::to_brain_as(
                    o,
                    format!("[Message from the owner] {text}"),
                    tasks::Origin::Owner(text.to_owned()),
                )
                .await,
            )
        }
        // The Inbox topic is the secretary's.
        Some(t) if crate::topics::inbox_if_any(o).await? == Some(t) => {
            return crate::secretary::owner_message(
                o,
                msg.message_id,
                text,
                msg.reply_to_message.as_ref().map(|r| r.message_id),
            )
            .await;
        }
        // A project's "needs you": the owner talks to the orchestrator about that project (never
        // to an agent directly), with what is open there for context.
        Some(t) if needs_you.is_some() => {
            let slug = needs_you.clone().unwrap_or_default();
            o.show_working(msg.message_id, From::Orchestrator, Some(t), BRAIN_TASK);
            o.record_owner_request(text).await;
            let open = open_there(o, &slug).await?;
            (
                BRAIN_TASK.to_owned(),
                tasks::to_brain_as(
                    o,
                    format!(
                        "[Message from the owner in {slug} · needs you{open}] {text}\n(Answer there: \
                         `fleet agent reply --project {slug} ...`.)"
                    ),
                    tasks::Origin::Owner(text.to_owned()),
                )
                .await,
            )
        }
        Some(t) => {
            // A task's topic from before tasks lost theirs, until the switch-over deletes it.
            let task: Option<TaskRow> = sqlx::query_as("select * from tasks where topic_id = $1")
                .bind(t)
                .fetch_optional(&o.db)
                .await?;
            match task {
                Some(task) => {
                    let from = o.task_sender(&task).await;
                    o.show_working(msg.message_id, from, Some(t), &task.id);
                    let r = tasks::deliver_as(
                        o,
                        &task,
                        format!("[Message from the human] {text}"),
                        tasks::Origin::Owner(text.to_owned()),
                    )
                    .await;
                    (task.id, r)
                }
                // Any other topic (one the fleet no longer uses): the orchestrator, told so.
                None => {
                    o.show_working(msg.message_id, From::Orchestrator, Some(t), BRAIN_TASK);
                    o.record_owner_request(text).await;
                    (
                        BRAIN_TASK.to_owned(),
                        tasks::to_brain_as(
                            o,
                            format!(
                                "[Message from the owner, in a Telegram topic the fleet no longer \
                                 uses; answer in General] {text}"
                            ),
                            tasks::Origin::Owner(text.to_owned()),
                        )
                        .await,
                    )
                }
            }
        }
    };
    // Kept for later (no node can take it now) or not delivered: nobody is working on it. Nor
    // while the agent waits on the owner in a Claude prompt (a plan, a question, a permission):
    // the message waits in its session until the owner answers, so only the 👀 stays. An open
    // `ask` blocks no session: the agent takes a turn on this message (often the answer, which
    // it then closes), and the owner is owed a reply like any other.
    let blocked = matches!(delivered, Ok(tasks::Delivered::ToRun))
        && sqlx::query_scalar::<_, bool>(
            "select exists(select 1 from human_items
                            where task_id = $1 and state = 'open' and blocking and kind <> 'ask')",
        )
        .bind(&task_id)
        .fetch_one(&o.db)
        .await
        .unwrap_or(false);
    if blocked || !matches!(delivered, Ok(tasks::Delivered::ToRun)) {
        o.stop_working(&task_id);
    }
    delivered.map(drop)
}

/// The project whose "needs you" topic this is, if it is one.
async fn needs_you_project(o: &Orchestrator, topic: i64) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("select slug from projects where needs_you_topic = $1")
            .bind(topic)
            .fetch_optional(&o.db)
            .await?,
    )
}

/// What waits on the owner in a project's "needs you", as context for the brain: its open cards
/// and items. Empty when nothing does.
async fn open_there(o: &Orchestrator, slug: &str) -> Result<String> {
    let cards: Vec<i64> = sqlx::query_scalar(
        "select id from triage_cards where project = $1 and state = 'open' order by id",
    )
    .bind(slug)
    .fetch_all(&o.db)
    .await?;
    let items: Vec<i64> = sqlx::query_scalar(
        "select id from human_items where project = $1 and state = 'open'
           and (route is distinct from 'triage' or carded_at is not null) order by id limit 20",
    )
    .bind(slug)
    .fetch_all(&o.db)
    .await?;
    let mut parts = vec![];
    if !cards.is_empty() {
        parts.push(format!(
            "open cards: {}",
            cards
                .iter()
                .map(|c| format!("C-{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !items.is_empty() {
        parts.push(format!(
            "open items: {}",
            items
                .iter()
                .map(|i| format!("Q-{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(if parts.is_empty() {
        String::new()
    } else {
        format!("; {}", parts.join("; "))
    })
}

async fn command(
    o: &Arc<Orchestrator>,
    msg: &Message,
    topic: Option<i64>,
    text: &str,
) -> Result<()> {
    let (cmd, arg) = text
        .split_once(char::is_whitespace)
        .map(|(c, a)| (c, a.trim()))
        .unwrap_or((text, ""));
    let cmd = cmd.split('@').next().unwrap_or(cmd);
    let html = match cmd {
        "/status" => status(o).await?,
        // Away is a setting, never a note (see `away`): `/away`, `/away 2026-12-07`, `/away 7d`.
        "/away" => {
            let until = crate::away::parse_until(arg)?;
            let until = crate::away::resolve(o, &until).await?;
            esc(&crate::away::set(o, "owner", until).await?)
        }
        "/back" => esc(&crate::away::clear(o, "owner").await?),
        // What waits on the owner, and what triage still holds (it comes to them on a card, or
        // at its deadline).
        "/queue" => {
            let items = human::open_items(o).await?;
            let cards: Vec<(i64, String)> = sqlx::query_as(
                "select id, project from triage_cards where state = 'open' order by id",
            )
            .fetch_all(&o.db)
            .await?;
            if items.is_empty() && cards.is_empty() {
                "Nothing is waiting on you.".into()
            } else {
                let mut s = String::from("<b>Waiting on you</b>\n");
                for (id, project) in &cards {
                    s.push_str(&format!("🧭 C-{id} · card · {}\n", esc(project)));
                }
                let held = |i: &crate::model::HumanItemRow| {
                    i.route.as_deref() == Some("triage") && i.carded_at.is_none()
                };
                for i in items.iter().filter(|i| !held(i)).take(30) {
                    s.push_str(&format!(
                        "{} Q-{} · {} · {}\n",
                        if i.blocking { "🔴" } else { "🟡" },
                        i.id,
                        esc(&i.kind),
                        esc(i.task_id.as_deref().or(i.project.as_deref()).unwrap_or("-"))
                    ));
                }
                let with_triage = items.iter().filter(|i| held(i)).count();
                if with_triage > 0 {
                    s.push_str(&format!(
                        "\n<i>{with_triage} more with triage, which settles them or brings them to you.</i>"
                    ));
                }
                s
            }
        }
        // Wakeups are scheduled behaviour that would otherwise be invisible.
        "/wakeups" => {
            let rows: Vec<crate::model::WakeupRow> = sqlx::query_as(
                "select * from wakeups where state in ('armed', 'drafting') order by fires_at nulls last, id limit 30",
            )
            .fetch_all(&o.db)
            .await?;
            if rows.is_empty() {
                "Nothing is waiting to be woken.".into()
            } else {
                let mut s = String::from("<b>Armed wakeups</b>\n");
                for w in &rows {
                    s.push_str(&format!(
                        "W-{} · {} · {}{} · {}\n",
                        w.id,
                        esc(&w.task_id),
                        match w.fires_at {
                            Some(f) => f.format("%Y-%m-%d %H:%M UTC").to_string(),
                            None => "when it holds".into(),
                        },
                        w.every
                            .as_deref()
                            .map(|e| format!(" (every {})", esc(e)))
                            .unwrap_or_default(),
                        esc(&clip(w.wish.as_deref().unwrap_or(&w.note), 120))
                    ));
                }
                s
            }
        }
        // What acts without asking, and the way to stop it.
        "/habits" => {
            let rows: Vec<crate::model::HabitRow> =
                sqlx::query_as("select * from habits order by id")
                    .fetch_all(&o.db)
                    .await?;
            if rows.is_empty() {
                "No habits yet. I offer one when I see you deciding the same thing over and \
                 over, and you decide whether to take it."
                    .into()
            } else {
                // The pointer first: a long list is cut at Telegram's limit from the end.
                let mut s = String::from(
                    "<b>Habits</b>\n<i>Pause or delete one, and see its full log, on the web \
                     page (/web).</i>\n",
                );
                if o.away.is_away() {
                    s.push_str("⏸ <i>All of them wait while you are away (/back).</i>\n");
                }
                for h in &rows {
                    s.push_str(&format!(
                        "{} H-{} · {}\n",
                        if h.active { "🔁" } else { "⏸" },
                        h.id,
                        esc(&crate::habits::describe(h)),
                    ));
                    // Where it stands, from its own log: the answer to "did it run?". A paused
                    // one already says why in its description.
                    if h.active {
                        let record = crate::habits::record(o, h.id).await?;
                        s.push_str(&format!(
                            "    <i>{}</i>\n",
                            esc(&clip(
                                &crate::habits::status(h, &record, chrono::Utc::now()),
                                140
                            ))
                        ));
                    }
                }
                s
            }
        }
        "/tasks" => {
            #[allow(clippy::type_complexity)]
            let rows: Vec<(String, String, String, bool, Option<chrono::DateTime<chrono::Utc>>)> =
                sqlx::query_as("select id, title, status, running, dispatched_at from tasks where id not in ('brain', 'secretary', 'retro', 'triage') and kind is distinct from 'estimate' and status not in ('done') order by updated_at desc limit 30")
                    .fetch_all(&o.db)
                    .await?;
            if rows.is_empty() {
                "No open tasks.".into()
            } else {
                // A task in progress whose agent finished its turn keeps the status `running`,
                // with no session behind it or with one Claude keeps open, idle, until the node
                // closes it: saying "running" there is not true (see the web UI's StatusBadge,
                // which reads the same way).
                let live: Vec<String> = rows
                    .iter()
                    .filter(|r| r.3)
                    .map(|r| r.0.clone())
                    .collect();
                let turns = crate::stuck::turns(o, &live).await?;
                rows.iter()
                    .map(|(id, t, s, live, dispatched)| {
                        let working = matches!(
                            crate::stuck::doing(*live, *dispatched, turns.get(id)),
                            crate::stuck::Doing::Working(_)
                        );
                        let shown = match (s.as_str(), working) {
                            ("running" | "planning", false) => "idle",
                            (other, _) => other,
                        };
                        format!(
                            "<b>{}</b> [{}]{} {}",
                            esc(id),
                            esc(shown),
                            if working { " ▶" } else { "" },
                            esc(t)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        // Tasks have no topics to say which one: it is named, as the owner names it (F-41).
        "/stop" => {
            anyhow::ensure!(!arg.is_empty(), "say which task: /stop F-41");
            let (task, stopped) = tasks::owner_stop(o, arg).await?;
            if stopped {
                format!("Stopping <b>{}</b>.", esc(&task.key()))
            } else {
                format!("<b>{}</b> was not running.", esc(&task.key()))
            }
        }
        // `/web` opens the dashboard; `/web /sessions?project=dap` opens exactly that page, so a
        // link can point at whatever is being discussed.
        "/web" => {
            let page = arg.trim();
            let page = if page.is_empty() { "/" } else { page };
            let url = crate::web::magic_link(o, page).await?;
            format!(
                "<a href=\"{}\">Open <code>{}</code></a> (link valid for one login).",
                esc(&url),
                esc(page)
            )
        }
        "/invite" => {
            let ticket = crate::web::new_invite(o).await?;
            format!("Run on the new host:\n<code>fleet join {}</code>\nSingle use.", esc(&ticket))
        }
        "/brain_reset" => {
            tasks::reset_builtin(o, crate::model::BRAIN_TASK).await?;
            "The orchestrator brain will start a fresh session on your next message.".into()
        }
        "/secretary_reset" => {
            tasks::reset_builtin(o, crate::model::SECRETARY_TASK).await?;
            "The secretary will start a fresh session with its next batch or your next message in the Inbox (its todos and rules stay).".into()
        }
        "/triage_reset" => {
            tasks::reset_builtin(o, crate::model::TRIAGE_TASK).await?;
            "Triage will start a fresh session with its next batch (what it decided stays on the record).".into()
        }
        "/retro_reset" => {
            tasks::reset_builtin(o, crate::model::RETRO_TASK).await?;
            "The retrospective will start a fresh session at its next run (its proposals stay)."
                .into()
        }
        // What the fleet concluded about its own days, and what came of it. `/retro now [days]`
        // asks for a review right away, over as many days as you say (the scheduled one covers
        // the last day).
        "/retro" if arg.split_whitespace().next() == Some("now") => {
            let days = arg
                .split_whitespace()
                .nth(1)
                .and_then(|d| d.parse::<i64>().ok())
                .unwrap_or(1);
            crate::retro::run_now(o, days).await?
        }
        "/retro" => {
            let rows: Vec<(i64, String, String, String, Option<String>)> = sqlx::query_as(
                "select id, area, title, state, task_id from retro_proposals
                  order by (state = 'open') desc, id desc limit 20",
            )
            .fetch_all(&o.db)
            .await?;
            let last: Option<(String, Option<String>, i32)> = sqlx::query_as(
                "select day, verdict, proposals from retro_runs order by day desc limit 1",
            )
            .fetch_optional(&o.db)
            .await?;
            let mut s = String::new();
            match last {
                Some((day, verdict, n)) => s.push_str(&format!(
                    "<b>Last retrospective · {}</b> ({n} proposal(s))\n{}\n\n",
                    esc(&day),
                    esc(verdict.as_deref().unwrap_or("still thinking…"))
                )),
                None => s.push_str(
                    "No retrospective has run yet. It runs daily once FLEET_RETRO_HOUR is set.\n\n",
                ),
            }
            if rows.is_empty() {
                s.push_str("No proposals.");
            } else {
                s.push_str("<b>Proposals</b>\n");
                for (id, area, title, state, task) in &rows {
                    s.push_str(&format!(
                        "{} P-{id} · {} · {}{}\n",
                        match state.as_str() {
                            "open" => "💡",
                            "tasked" => "🛠",
                            _ => "✖",
                        },
                        esc(area),
                        esc(&clip(title, 90)),
                        task.as_deref()
                            .map(|t| format!(" → {}", esc(t)))
                            .unwrap_or_default()
                    ));
                }
                s.push_str("<i>Its cards in the fleet's “needs you” have Make task and Dismiss.</i>");
            }
            s
        }
        "/help" | "/start" => "Write in General to talk to the orchestrator, in a project's “needs you” to talk to it about that project, or in 📋 Inbox to talk to the secretary. Reply to a card or a question to answer it. A task's work is on its page (/web).\n/status /queue /tasks /habits /retro /wakeups /stop F-n /web /invite /brain_reset /secretary_reset /triage_reset /retro_reset\n/away [2026-12-07 | 7d] silences pings and holds new work while the secretary keeps writing todos; /back ends it with a catch-up.".into(),
        _ => format!("Unknown command {}. Try /help.", esc(cmd)),
    };
    o.chat
        .send(
            From::Orchestrator,
            topic,
            &html,
            vec![],
            Some(msg.message_id),
            // An answer to a command the owner just typed.
            Notify::Silent,
        )
        .await?;
    Ok(())
}

async fn status(o: &Orchestrator) -> Result<String> {
    let nodes: Vec<crate::model::NodeRow> = sqlx::query_as("select * from nodes order by name")
        .fetch_all(&o.db)
        .await?;
    let mut s = String::new();
    // First: while it holds, it explains why the fleet is quiet.
    if let Some(away) = crate::away::status_line(o).await {
        s.push_str(&format!(
            "🏖 <b>You are {}</b>: pings silent, new work held, todos still captured (/back).\n\n",
            esc(&away)
        ));
    }
    // Then who has written to the owner with nothing come of it (see `capture`): a status that
    // fails to tell it still shows the rest.
    match crate::capture::status_line(o).await {
        Ok(Some(line)) => s.push_str(&format!("📭 {}\n\n", esc(&line))),
        Ok(None) => {}
        Err(e) => tracing::warn!("the capture line of /status failed: {e:#}"),
    }
    s.push_str("<b>Nodes</b>\n");
    for n in &nodes {
        let disk = match (
            crate::disk::DiskState::parse(&n.disk_state),
            crate::disk::least_free(n),
        ) {
            (crate::disk::DiskState::Ok, _) | (_, None) => String::new(),
            (state, Some(free)) => format!(
                " · {} {} free",
                if state == crate::disk::DiskState::Full {
                    "🛑"
                } else {
                    "💾"
                },
                crate::disk::bytes(free)
            ),
        };
        s.push_str(&format!(
            "{} {} · {}/{} agents · {} projects{}\n",
            if n.online { "🟢" } else { "⚪" },
            esc(&n.name),
            n.running.0.len(),
            n.max_agents,
            n.projects.0.len(),
            disk
        ));
    }
    if nodes.is_empty() {
        s.push_str("none yet (/invite)\n");
    }
    let (active, waiting): (i64, i64) = sqlx::query_as(
        "select count(*) filter (where status in ('planning','running','waiting')), count(*) filter (where status = 'queued') from tasks where id not in ('brain', 'secretary')",
    )
    .fetch_one(&o.db)
    .await?;
    let open: i64 = sqlx::query_scalar("select count(*) from human_items where state = 'open'")
        .fetch_one(&o.db)
        .await?;
    let free_bots: i64 = sqlx::query_scalar("select count(*) from bots where agent_id is null")
        .fetch_one(&o.db)
        .await?;
    s.push_str(&format!("\n<b>Tasks</b>: {active} active, {waiting} queued\n<b>Waiting on you</b>: {open}\n<b>Free bots</b>: {free_bots}"));
    if free_bots < 2 {
        s.push_str(" ⚠️ add bots on the web Agents page");
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_parsing() {
        assert!(matches!(
            callback("h|12|3").unwrap(),
            (12, Answer::Choice(3))
        ));
        assert!(matches!(callback("p|5|ok").unwrap(), (5, Answer::Approve)));
        assert!(matches!(callback("a|5|y").unwrap(), (5, Answer::Allow)));
        assert!(matches!(callback("a|5|n").unwrap(), (5, Answer::Deny)));
        assert!(matches!(callback("x|5|y").unwrap(), (5, Answer::Accept)));
        assert!(matches!(callback("x|5|n").unwrap(), (5, Answer::Dismiss)));
        assert!(callback("zz|5|n").is_err());
        assert!(callback("h|x|1").is_err());
    }

    /// An agent bot nobody added to the group (what a managed bot is when Telegram creates it)
    /// gets "chat not found" for everything it sends there. Its message goes out as the
    /// orchestrator instead, the owner is told once, and the bot is left alone for a while.
    #[tokio::test]
    async fn a_bot_outside_the_group_hands_its_message_to_the_orchestrator() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sent = |id: i64| {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": {"message_id": id, "date": 0, "chat": {"id": -100, "type": "supergroup"}}
            }))
        };
        Mock::given(method("POST"))
            .and(path("/bot1:orch/sendMessage"))
            .respond_with(sent(42))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/bot2:agent/sendMessage"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "ok": false, "error_code": 400, "description": "Bad Request: chat not found"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/bot2:agent/getMe"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": {"id": 77, "is_bot": true, "first_name": "dev 2", "username": "dev_2_bot"}
            })))
            .mount(&server)
            .await;
        let orch = Bot::with_base_url("1:orch", server.uri()).unwrap();
        let chat = TelegramChat::new(orch, -100, 1, Some(server.uri()));
        chat.add_bot(9, "2:agent").await.unwrap();

        let id = chat
            .send(
                From::Bot(9),
                Some(5),
                "plan ready",
                vec![],
                None,
                Notify::Sound,
            )
            .await
            .unwrap();
        assert_eq!(id, 42, "the orchestrator's copy is the message");
        // Again: the bot is not asked a second time, and the owner is not told twice.
        chat.send(
            From::Bot(9),
            Some(5),
            "a post",
            vec![],
            None,
            Notify::Silent,
        )
        .await
        .unwrap();

        let calls = server.received_requests().await.unwrap();
        let to = |p: &str| calls.iter().filter(|r| r.url.path() == p).count();
        assert_eq!(
            to("/bot2:agent/sendMessage"),
            1,
            "tried once, then left alone"
        );
        let orch_bodies: Vec<String> = calls
            .iter()
            .filter(|r| r.url.path() == "/bot1:orch/sendMessage")
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .collect();
        assert_eq!(
            orch_bodies.len(),
            3,
            "two messages and one notice: {orch_bodies:?}"
        );
        let notices: Vec<&String> = orch_bodies
            .iter()
            .filter(|b| b.contains("as an admin"))
            .collect();
        assert_eq!(notices.len(), 1, "{orch_bodies:?}");
        assert!(
            notices[0].contains("@dev_2_bot"),
            "it names the bot: {}",
            notices[0]
        );
        assert!(
            orch_bodies
                .iter()
                .any(|b| b.contains("plan ready") && b.contains("\"message_thread_id\":5")),
            "the message keeps its topic: {orch_bodies:?}"
        );

        // Given again (the owner put it in the group, then added it once more), it is tried at
        // once.
        chat.add_bot(9, "2:agent").await.unwrap();
        chat.send(From::Bot(9), None, "again", vec![], None, Notify::Silent)
            .await
            .unwrap();
        let calls = server.received_requests().await.unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|r| r.url.path() == "/bot2:agent/sendMessage")
                .count(),
            2
        );
    }

    /// The other ways an agent's bot meets the group: editing a message the orchestrator sent
    /// in its place, "typing…" from a bot nobody added, and a bot whose token was revoked. Each
    /// lands with the orchestrator, and the owner is told the fix that applies.
    #[tokio::test]
    async fn edits_typing_and_a_revoked_token_fall_back_too() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let ok = |result: serde_json::Value| {
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": result}))
        };
        let message = |id: i64| serde_json::json!({"message_id": id, "date": 0, "chat": {"id": -100, "type": "supergroup"}});
        let refusal = |code: u16, description: &str| {
            ResponseTemplate::new(code).set_body_json(serde_json::json!({
                "ok": false, "error_code": code, "description": description
            }))
        };
        let me = |name: &str| {
            ok(serde_json::json!({"id": 1, "is_bot": true, "first_name": name, "username": name}))
        };
        for (p, r) in [
            ("/bot1:orch/sendMessage", ok(message(42))),
            ("/bot1:orch/editMessageText", ok(serde_json::json!(true))),
            (
                "/bot3:edit/editMessageText",
                refusal(400, "Bad Request: message can't be edited"),
            ),
            ("/bot3:edit/sendMessage", ok(message(7))),
            (
                "/bot4:typing/sendChatAction",
                refusal(403, "Forbidden: bot is not a member of the supergroup chat"),
            ),
            ("/bot4:typing/getMe", me("typing_bot")),
            ("/bot5:revoked/sendMessage", refusal(401, "Unauthorized")),
            ("/bot5:revoked/getMe", refusal(401, "Unauthorized")),
        ] {
            Mock::given(method("POST"))
                .and(path(p))
                .respond_with(r)
                .mount(&server)
                .await;
        }
        let orch = Bot::with_base_url("1:orch", server.uri()).unwrap();
        let chat = TelegramChat::new(orch, -100, 1, Some(server.uri()));
        for (id, token) in [(3, "3:edit"), (4, "4:typing"), (5, "5:revoked")] {
            chat.add_bot(id, token).await.unwrap();
        }
        let count = |calls: &[wiremock::Request], p: &str| {
            calls.iter().filter(|r| r.url.path() == p).count()
        };

        // An edit the bot may not make is the orchestrator's, and shuts nothing out: the bot's
        // next message is its own.
        chat.edit(From::Bot(3), 77, "answered", vec![])
            .await
            .unwrap();
        assert_eq!(
            chat.send(From::Bot(3), None, "next", vec![], None, Notify::Silent)
                .await
                .unwrap(),
            7
        );
        // "Typing…" refused: the bot is shut out before it says anything, and its first message
        // goes out as the orchestrator.
        chat.typing(From::Bot(4), Some(2)).await.unwrap();
        assert_eq!(
            chat.send(
                From::Bot(4),
                Some(2),
                "first words",
                vec![],
                None,
                Notify::Silent
            )
            .await
            .unwrap(),
            42
        );
        // A revoked token: the same, with the fix that applies to it.
        assert_eq!(
            chat.send(From::Bot(5), None, "lost?", vec![], None, Notify::Silent)
                .await
                .unwrap(),
            42
        );

        let calls = server.received_requests().await.unwrap();
        assert_eq!(count(&calls, "/bot1:orch/editMessageText"), 1);
        assert_eq!(count(&calls, "/bot3:edit/sendMessage"), 1);
        assert_eq!(count(&calls, "/bot4:typing/sendMessage"), 0);
        let notices: Vec<String> = calls
            .iter()
            .filter(|r| r.url.path() == "/bot1:orch/sendMessage")
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .filter(|b| b.contains("cannot post in this group"))
            .collect();
        assert_eq!(notices.len(), 2, "one per shut-out bot: {notices:?}");
        assert!(
            notices
                .iter()
                .any(|n| n.contains("@typing_bot") && n.contains("as an admin")),
            "{notices:?}"
        );
        assert!(
            notices
                .iter()
                .any(|n| n.contains("agent bot 5") && n.contains("a new token")),
            "{notices:?}"
        );
    }
}
