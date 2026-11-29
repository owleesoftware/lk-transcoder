# lk-transcoder

Transcoder app for Lightkeeper.

Part of Lightkeeper, built at owleesoftware in the owlee software factory. The
shared conventions, skills and hooks come from the factory's plugin
(`owlee-factory@owlee-software-factory`). The project's decisions, designs
and current state are in its brain, `../lk-cerebrum` when checked out beside
this repo. This file holds only facts about this repository.

## Build

<!-- command(s) to build; delete this comment once filled -->

## Test

<!-- command(s) to run the full test suite -->

## Run

<!-- command(s) to run locally -->

## Local gotchas

<!-- anything an agent cannot infer from the code: flaky tests, required services, env var names (never values) -->

## Guardrails

- Never force-push to or delete `main`. A hook blocks it.
- Do not weaken CI, skip tests or lower thresholds to make a change pass.
- Secrets live outside the repo. Reading `.env*` is denied.
- A pull request is merged only with its checks green.

Last updated: 2026-11-29
