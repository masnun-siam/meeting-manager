# PRD — Choose what writes the summary

**Status:** Approved · **Date:** 2026-12-28 · **Slug:** `summary-providers` · **Owner:** Siam · **Priority:** medium · **Repo:** masnun-siam/meeting-manager (private)

This document is the source of truth for the feature. It changes [meeting-recorder.md](meeting-recorder.md) (FR-13, FR-18, "Claude errors", "Security") and [desktop-app.md](desktop-app.md) (FR-20, Settings); where they disagree, this PRD wins.

## Overview

The summary step can be run by Claude Code (the default, unchanged), Qwen Code, OpenCode, Hermes Agent, or any server with an OpenAI-compatible chat completions API. The choice is one setting for all meetings, made with `meeting config set-provider` or in the desktop app's Settings.

## Problem

The summary was tied to Claude Code. A user without it, or who wants a local model, could not use the tool at all.

## Goals

- One setting picks the provider; everything before and after the summary stays the same.
- An existing config behaves exactly as before.
- Every provider keeps the rule that the transcript is untrusted input: no tools, and only a reply that fits the summary's schema is accepted.

## Non-goals

- A provider per meeting, or falling back to a second provider when one fails.
- Streaming, chunking of long transcripts, or an automatic retry with another prompt. A failed job keeps its transcript, so Retry costs only the summary.
- Changing the transcription provider.

## Requirements

- **FR-1 Provider setting.** `config.toml` has an optional `[summary]` table: `provider` (`claude`, `openai`, `qwen`, `opencode` or `hermes`), `model`, `command` (absolute path of the CLI) and `base_url` (`openai`). No table means Claude Code with `opus`.
    - Acceptance: with no table, the `claude` command line and stdin are byte for byte what they were.
- **FR-2 `meeting config set-provider <provider> [--model] [--base-url] [--command]`.** Checks the choice, then replaces the whole table. A CLI is looked up on `PATH` and in the usual install folders, and must answer `--version`. `openai` needs an address and a model. A refused choice changes nothing.
- **FR-3 Server address.** `https` to any host; plain `http` only to this machine or the private network: loopback, private or link-local IP addresses, `localhost` and `.local` names. An address with a user name, a query or a fragment is refused. Redirects are not followed.
- **FR-4 API key.** `meeting config set-summary-key` reads it from a hidden prompt into the Keychain, stored per server (`scheme://host:port`), so changing the address never sends an old key to a new server. An empty answer removes it. It is optional: local servers often need none. It is never in the config, the log, an argument or an error.
- **FR-5 No tools.**

    | Provider | How |
    |---|---|
    | Claude Code | `--tools ""` |
    | Server | the request has no `tools` |
    | Qwen Code | `--safe-mode`, every built-in tool excluded by name, and `--max-tool-calls 0`, which ends the run if a later version adds a tool and the model calls it |
    | OpenCode | an agent with every tool off and every permission denied |
    | Hermes | `--toolsets context_engine`, a toolset that holds no tools |

    The CLIs run in an empty temporary folder, so no project's instructions are read.
- **FR-6 Checked reply.** Qwen Code and servers are given the JSON schema; a server that refuses it (HTTP 400 or 422) is asked once more without it. The prompt holds the schema for every provider except Claude Code and Qwen Code. Every reply is checked against the summary's types. An error never quotes the reply.
- **FR-7 No copy left behind.** The session that OpenCode and Hermes store, transcript included, is deleted when the run ends by itself. A failed deletion is logged and does not fail the job. Qwen Code runs with chat recording off.
- **FR-8 Doctor.** Only the chosen provider is checked: `claude` and `claude_login` for Claude Code, `summary_tool` (the CLI answers `--version`) or `summary_server` (it answers and does not refuse the key).
- **FR-9 Install.** `meeting install` no longer fails without `claude`: it says how to install it or to choose another provider. It keeps an existing choice.
- **FR-10 Desktop Settings.** A Summary section picks the provider, model, server address and key. The app runs the `meeting` tool to save them; the key goes to the tool's stdin, and the app never reads the Keychain.

## Accepted risks

- **Hermes shows the transcript to other programs.** Its one-shot mode takes the prompt only as an argument, so any program of the same Mac can read it with `ps` while the summary runs. Settings says so. A transcript too long for an argument (about 1 MB) fails with a message naming the fix.
- **Plain http on the private network** sends the transcript and key unencrypted over that network.
- **A run that is killed leaves its session.** After the 15-minute limit, or when `--continue` stops a run, OpenCode or Hermes may keep that one session, transcript included, in its own history.
- **Smaller models may fail the schema.** The job then fails at `summarising` and names the reason.
- **The CLIs' own settings still apply** where they have no switch: OpenCode's and Hermes' user configuration (model, account, plugins) is used.

## Testing

- Unit tests with stub CLIs and a loopback server: arguments, stdin, no tools, error texts without content, session deletion, address rules, key handling, doctor and install.
- Manual gate per provider when its CLI is upgraded: point it at a server that records requests and check that `tools` is empty.

## Decisions

- 2026-12-28 **D1 Hermes is included, restricted.** Decided by: Siam, "Include, restricted".
- 2026-12-28 **D2 Chosen in the config, the CLI and the desktop app.** Decided by: Siam, "Config + CLI + desktop app".
- 2026-12-28 **D3 Plain http is allowed on the private network, not only on this machine.** Decided by: Siam, "Also HTTP on private LAN".
- 2026-12-28 **D4 No feature flag, one PR.** The default is unchanged. Decided by: Siam, "No flag, one PR (Recommended)".
- 2026-12-28 **D5 Smaller rules set while implementing, proposed by Claude for the owner's review in the PR:** the key is stored per server; `install` no longer requires `claude`; one retry without the schema on HTTP 400 or 422 and no other retry; OpenCode and Hermes sessions are deleted.

## Related

- Issue: [#308](https://github.com/masnun-siam/meeting-manager/issues/308)
