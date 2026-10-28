# Nazar — what comes after v1

> The single list of work that is wanted but not scheduled. Decisions and the work-package
> log live in [PROJECT.md](PROJECT.md); the public one-paragraph version is the README's
> Roadmap. An entry leaves this file when it becomes a work package there.

*A workspace — every terminal on one screen, inside the Nazar window — **left this file on
2026-10-29**: it is work packages N-WP22 – N-WP29 in [PROJECT.md](PROJECT.md) §6, and its
design is [PANES.md](PANES.md).*

**Compressed Codex rollouts.** Nazar picks a Codex rollout with
`CODEX_ROLLOUT_SUFFIX = '.jsonl'`, and Codex compresses rollouts older than seven days to
`.jsonl.zst`. A live thread's rollout is far newer than that, so the canvas loses nothing it
shows today; what empties out is old day directories. Recognising the name, and marking such
a thread unreadable rather than absent, is about an hour. Measured in nazar-tray, which fixed
the same line as its T-WP25 on 2026-09-15 (its `docs/FUTURE.md`).
