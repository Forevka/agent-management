//! The owner's Test of a Claude account (the orchestrator's `accounts`): one short `claude -p`
//! signed in with that account and nothing else, and what came back.

use std::{process::Stdio, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use fleet_proto::{AccountTest, AccountTested, Body};
use tokio::{io::AsyncWriteExt, process::Command};

use crate::Node;

const TIMEOUT: Duration = Duration::from_secs(120);

impl Node {
    pub(crate) fn account_test(self: &Arc<Self>, t: AccountTest) {
        let this = self.clone();
        tokio::spawn(async move {
            let answer = match this.run_account_test(&t).await {
                Ok(a) => a,
                Err(e) => AccountTested {
                    id: t.id.clone(),
                    ok: false,
                    detail: redact(&format!("{e:#}"), t.account.secret()),
                    source: None,
                },
            };
            this.client.send(Body::AccountTested(answer));
        });
    }

    async fn run_account_test(&self, t: &AccountTest) -> Result<AccountTested> {
        let command = self
            .config
            .lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.claude_command.clone())
            .unwrap_or_else(|| vec!["claude".into()]);
        let (program, base) = command
            .split_first()
            .context("the node's claude command is empty")?;
        let program = crate::runner::resolve_program(program)?;
        let dir = self.data_dir.join("account-test");
        std::fs::create_dir_all(&dir)?;
        let mut cmd = Command::new(&program);
        cmd.args(test_args(base, &t.model))
            .current_dir(&dir)
            .env_remove(crate::update::SELF_UPDATE_ENV)
            .envs(
                self.claude_config_env()
                    .map(|d| ("CLAUDE_CONFIG_DIR", d.into_os_string())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::runner::sign_in(&mut cmd, &t.account);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {}", program.display()))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(b"Reply with the single word OK.").await?;
        }
        let out = tokio::time::timeout(TIMEOUT, child.wait_with_output())
            .await
            .context("Claude did not answer within two minutes")??;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let (mut ok, mut detail, source) = read_test(&stdout, &stderr);
        // A turn that worked under another login (a key or helper in this machine's Claude
        // settings beats the account's token) is no pass: a worker run here would be stopped.
        if let Some(src) = source.as_deref()
            && !crate::runner::signed_in_with(&t.account, src)
        {
            ok = false;
            detail = format!(
                "Claude signed in with {src}, not this account: a login in this node's Claude \
                 settings (an apiKeyHelper, or a key in their env) takes precedence. {detail}"
            );
        }
        Ok(AccountTested {
            id: t.id.clone(),
            ok,
            detail: redact(&detail, t.account.secret()),
            source,
        })
    }
}

/// The test's command line after the node's program: its arguments without a model of their
/// own, then one turn with no tools or MCP servers, in stream-json so the `init` line says which
/// login Claude used. The settings are read from the same sources as a worker's run (no
/// `--setting-sources`): an `apiKeyHelper` or a key in the user's settings beats the account's
/// token there, and a test that skipped them would pass an account the runs cannot use.
pub fn test_args(base: &[String], model: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut skip = false;
    for a in base {
        if skip {
            skip = false;
            continue;
        }
        if a == "--model" {
            skip = true;
            continue;
        }
        if a.starts_with("--model=") {
            continue;
        }
        args.push(a.clone());
    }
    args.extend(
        [
            "-p",
            "--model",
            model,
            "--tools=",
            "--strict-mcp-config",
            "--no-session-persistence",
            "--output-format",
            "stream-json",
            "--verbose",
        ]
        .map(str::to_owned),
    );
    args
}

/// Whether the turn worked, what to show, and the `init` line's `apiKeySource`.
pub fn read_test(stdout: &str, stderr: &str) -> (bool, String, Option<String>) {
    let mut source = None;
    let mut result: Option<(bool, String)> = None;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                source = v["apiKeySource"].as_str().map(str::to_owned);
            }
            Some("result") => {
                let failed = v["is_error"].as_bool().unwrap_or(false);
                let text = v["result"].as_str().unwrap_or_default().trim().to_owned();
                result = Some((!failed, text));
            }
            _ => {}
        }
    }
    match result {
        Some((ok, text)) => (ok, clip(&text, 300), source),
        None => (
            false,
            clip(
                stderr
                    .trim()
                    .lines()
                    .last()
                    .unwrap_or("Claude printed no result"),
                300,
            ),
            source,
        ),
    }
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn redact(text: &str, secret: &str) -> String {
    let mut t = text.to_owned();
    fleet_proto::redact::redact_secrets(&mut t, &[secret.to_owned()]);
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_reads_the_login_and_the_answer() {
        let out = r#"{"type":"system","subtype":"init","apiKeySource":"CLAUDE_CODE_OAUTH_TOKEN"}
{"type":"result","is_error":false,"result":"OK"}"#;
        assert_eq!(
            read_test(out, ""),
            (true, "OK".into(), Some("CLAUDE_CODE_OAUTH_TOKEN".into()))
        );
        let bad =
            r#"{"type":"result","is_error":true,"result":"Invalid API key · Please run /login"}"#;
        assert!(!read_test(bad, "").0);
        assert_eq!(read_test("", "error: nope").1, "error: nope");
        let args = test_args(&["--model".into(), "opus".into()], "claude-haiku-5-5");
        assert!(!args.contains(&"opus".to_owned()));
        assert!(args.contains(&"--tools=".to_owned()));
        // The settings a worker's run reads, so a login there that beats the token shows.
        assert!(!args.iter().any(|a| a.starts_with("--setting-sources")));
    }
}
