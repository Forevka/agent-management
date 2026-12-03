-- An MCP server of the kit whose tools the owner allows without asking (`kit::set_allowed`): a
-- worker's session starts with `--allowedTools mcp__<name>` for it, so its calls never become a
-- permission prompt. For servers that cannot write or spend, such as a code index, whose prompts
-- only ever came back "allow".
--
-- A column with a default only: the previous release neither writes nor reads it, and every
-- server stays as it was (asking).
alter table kit_items add column allowed boolean not null default false;
