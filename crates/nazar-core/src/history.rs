//! The history scanner: every past session under `~/.claude/projects`. The port of
//! `packages/core/src/history.ts`.
//!
//! Claude Code keeps every session it has run until `cleanupPeriodDays` expires it, and the
//! largest transcripts reach tens of megabytes, so this is built around one rule:
//!
//! > **List directories. Parse nothing until someone opens a session.**
//!
//! [`HistoryScanner::list`] and [`HistoryScanner::ids`] are a directory walk plus one `stat`
//! per transcript and per subagent file, never an `open`; the walk is reused for
//! [`DEFAULT_INDEX_TTL_MS`]. Fields that can only come from inside a file (`model`, `tokens`,
//! `durationMs`) are absent from a listing row until that session has been opened, and then
//! come from the parse cache. They are never inferred and never shown as `0`.
//!
//! [`HistoryScanner::open`] reuses the live path whole — [`TranscriptTailer`],
//! [`extract_transcript_line`], [`TranscriptStats`], [`read_subagents_dir`],
//! [`build_agent_tree`] — so there is one parser and the metadata-only guarantee has one
//! place to hold. A history tree is built with `session_gone` (nothing will be appended to a
//! finished session) and, unless task text is on, with `omit_description`: the prose a person
//! wrote into `meta.json` is never constructed into a history object at all.
//!
//! Three limits keep an open bounded: at most [`DEFAULT_CONCURRENCY`] files are read at once
//! (scoped threads), a transcript is drained in [`READ_SLICE_BYTES`] slices, and parsed
//! sessions are cached by `(path, size, mtime, the shape of subagents/)` in an LRU of
//! [`DEFAULT_CACHE_LIMIT`] entries. Task text is frozen at construction: with it off nothing
//! cached ever holds any, and turning it on means building a new scanner.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::agent_tree::{AgentActivity, BuildAgentTreeOptions, build_agent_tree};
use crate::files::{self, EntryKind, Listing, Stat};
use crate::js;
use crate::model::{History, HistoryIdsResult, HistoryListPage, HistorySummary};
use crate::paths::session_transcript_paths;
use crate::poll::SharedClock;
use crate::project_slug::{Platform, project_display_for};
use crate::subagent_meta::{cmp_utf16, read_subagents_dir};
use crate::task_text::ExtractOptions;
use crate::transcript_extract::extract_transcript_line;
use crate::transcript_stats::{AgentBridge, TokenTotals, TranscriptStats, add_totals};
use crate::transcript_tailer::{TailerOptions, TranscriptTailer};

/// Files opened at once while building one session's frozen tree.
pub const DEFAULT_CONCURRENCY: usize = 4;
/// Parsed sessions kept in memory. The 51st open evicts the coldest.
pub const DEFAULT_CACHE_LIMIT: usize = 50;
/// Sessions per page when the caller does not say.
pub const DEFAULT_PAGE_SIZE: u64 = 50;
/// Largest page a caller may ask for.
pub const MAX_PAGE_SIZE: u64 = 500;
/// How long a directory listing is reused before it is walked again, in milliseconds.
pub const DEFAULT_INDEX_TTL_MS: f64 = 2000.0;
/// How much of one transcript is held in memory at a time.
pub const READ_SLICE_BYTES: u64 = 4 << 20;

/// One page request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryListOptions {
    /// Sessions to return; clamped to `1..=MAX_PAGE_SIZE`. Default [`DEFAULT_PAGE_SIZE`].
    pub limit: Option<u64>,
    /// How many of the newest sessions to skip.
    pub offset: Option<u64>,
    /// Only sessions whose project label equals this.
    pub project: Option<String>,
}

/// Counters the laziness tests assert against. Diagnostics only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HistoryScannerStats {
    /// Directory walks that actually hit the filesystem.
    pub walks: u64,
    /// `stat` calls made while listing.
    pub stats: u64,
    /// Transcript files opened. A listing never moves this.
    pub file_reads: u64,
    /// Sessions parsed from disk.
    pub parses: u64,
    /// Opens answered from the cache.
    pub cache_hits: u64,
    /// Opens that parsed.
    pub cache_misses: u64,
    /// Entries in the cache.
    pub cache_size: u64,
    /// Entries dropped past the limit.
    pub evictions: u64,
}

/// How a scanner is built.
#[derive(Clone)]
pub struct HistoryScannerOptions {
    /// Root of the per-project transcript store (`paths::projects_dir_path`).
    pub projects_dir: PathBuf,
    /// Home directory collapsed to `~` in a project label.
    pub home: String,
    /// Which slug rule the home is folded with.
    pub platform: Platform,
    /// Parsed sessions kept; at least 1.
    pub cache_limit: usize,
    /// Files read at once; at least 1.
    pub concurrency: usize,
    /// How long a listing is reused, in milliseconds.
    pub index_ttl_ms: f64,
    /// Read the human turn's text out of a session being opened. Frozen at construction.
    pub task_text: bool,
    /// The clock: `generatedAt`, the index age and `listMs` come from it.
    pub clock: SharedClock,
}

impl std::fmt::Debug for HistoryScannerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryScannerOptions")
            .field("projects_dir", &self.projects_dir)
            .field("cache_limit", &self.cache_limit)
            .field("concurrency", &self.concurrency)
            .field("index_ttl_ms", &self.index_ttl_ms)
            .field("task_text", &self.task_text)
            .finish_non_exhaustive()
    }
}

impl HistoryScannerOptions {
    /// The shipped limits, task text off, this build's platform.
    #[must_use]
    pub fn new(
        projects_dir: impl Into<PathBuf>,
        home: impl Into<String>,
        clock: SharedClock,
    ) -> Self {
        HistoryScannerOptions {
            projects_dir: projects_dir.into(),
            home: home.into(),
            platform: Platform::current(),
            cache_limit: DEFAULT_CACHE_LIMIT,
            concurrency: DEFAULT_CONCURRENCY,
            index_ttl_ms: DEFAULT_INDEX_TTL_MS,
            task_text: false,
            clock,
        }
    }
}

/// One session transcript found on disk, before anything was opened.
#[derive(Debug, Clone)]
struct IndexEntry {
    session_id: String,
    project: String,
    project_dir: PathBuf,
    transcript: PathBuf,
    transcript_bytes: u64,
    last_write_at: f64,
    agent_count: Option<u64>,
    /// How many subagent files, their bytes together and the newest mtime among them: the
    /// half of a session's total that does not live in its own transcript (N-WP20).
    agents_signature: Option<String>,
}

#[derive(Debug, Clone)]
struct Index {
    entries: Vec<IndexEntry>,
    by_session_id: HashMap<String, usize>,
    warnings: u64,
    built_at: f64,
    list_ms: f64,
}

/// Run `task` over `items` on at most `limit` scoped threads, results in item order.
fn map_limit<T: Sync, R: Send>(items: &[T], limit: usize, task: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = limit.max(1).min(items.len());
    if workers <= 1 {
        return items.iter().map(task).collect();
    }
    let cursor = AtomicUsize::new(0);
    let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    let done: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let index = cursor.fetch_add(1, Ordering::SeqCst);
                        let Some(item) = items.get(index) else { break };
                        mine.push((index, task(item)));
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    for (index, result) in done.into_iter().flatten() {
        out[index] = Some(result);
    }
    out.into_iter().flatten().collect()
}

/// One transcript read whole, in slices, through the live path's tailer and extractor.
struct TranscriptRead {
    stats: TranscriptStats,
    bytes_read: u64,
    last_write_at: Option<f64>,
}

fn read_transcript(file: &Path, extract: ExtractOptions) -> TranscriptRead {
    let mut tailer = TranscriptTailer::new(
        file,
        TailerOptions {
            max_bytes_per_read: Some(READ_SLICE_BYTES),
            ..TailerOptions::default()
        },
    );
    let mut stats = TranscriptStats::new();
    let mut bytes_read = 0;
    let mut last_write_at = None;
    loop {
        let result = tailer.read();
        if result.mtime_ms.is_some() {
            last_write_at = result.mtime_ms;
        }
        // A file that shrank under us is not the file we started: begin again.
        if result.restarted {
            stats.reset();
        }
        for line in &result.lines {
            if let Some(event) = extract_transcript_line(line, extract) {
                stats.add(&event);
            }
        }
        bytes_read += result.bytes_read;
        if result.bytes_read == 0 {
            break;
        }
    }
    TranscriptRead {
        stats,
        bytes_read,
        last_write_at,
    }
}

/// What one project directory contributed to the index.
struct ProjectScan {
    entries: Vec<IndexEntry>,
    warnings: u64,
    stats: u64,
}

/// The scanner. One per process: it owns the parse cache. Methods take `&mut self`; the
/// join holds it behind a mutex, which also gives the TypeScript's "a second caller waits
/// for the walk in flight".
pub struct HistoryScanner {
    options: HistoryScannerOptions,
    extract_options: ExtractOptions,
    /// Least recently used first.
    cache: Vec<(String, Arc<History>)>,
    index: Option<Index>,
    counters: HistoryScannerStats,
}

impl std::fmt::Debug for HistoryScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryScanner")
            .field("options", &self.options)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl HistoryScanner {
    /// A scanner that has read nothing yet.
    #[must_use]
    pub fn new(options: HistoryScannerOptions) -> Self {
        let options = HistoryScannerOptions {
            cache_limit: options.cache_limit.max(1),
            concurrency: options.concurrency.max(1),
            ..options
        };
        HistoryScanner {
            extract_options: ExtractOptions {
                task_text: options.task_text,
            },
            options,
            cache: Vec::new(),
            index: None,
            counters: HistoryScannerStats::default(),
        }
    }

    /// The counters, with the cache's size.
    #[must_use]
    pub fn stats(&self) -> HistoryScannerStats {
        HistoryScannerStats {
            cache_size: self.cache.len() as u64,
            ..self.counters
        }
    }

    /// Throw the parse cache and the directory index away.
    pub fn clear(&mut self) {
        self.cache.clear();
        self.index = None;
    }

    fn now(&self) -> f64 {
        self.options.clock.now_ms()
    }

    /// One page of past sessions, newest write first. Opens no transcript.
    pub fn list(&mut self, options: &HistoryListOptions) -> HistoryListPage {
        self.ensure_index(false);
        let index = self.index.as_ref().expect("an index was just built");
        let wanted: Vec<&IndexEntry> = index
            .entries
            .iter()
            .filter(|entry| {
                options
                    .project
                    .as_ref()
                    .is_none_or(|project| entry.project == *project)
            })
            .collect();

        let offset = options.offset.unwrap_or(0);
        let limit = options
            .limit
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, MAX_PAGE_SIZE);
        let total = wanted.len() as u64;
        let start = offset.min(total) as usize;
        let end = offset.saturating_add(limit).min(total) as usize;
        let page = &wanted[start..end];

        let mut projects: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for entry in &wanted {
            if seen.insert(entry.project.as_str()) {
                projects.push(entry.project.clone());
            }
        }

        let sessions = page.iter().map(|entry| self.summary_of(entry)).collect();
        let shown = page.len() as u64;
        HistoryListPage {
            generated_at: self.now(),
            total,
            offset,
            sessions,
            projects,
            next_offset: (offset.saturating_add(shown) < total).then(|| offset + shown),
            list_ms: index.list_ms,
            warnings: index.warnings,
        }
    }

    /// Every session id in the store, in one answer and in listing order. Never a page.
    pub fn ids(&mut self) -> HistoryIdsResult {
        self.ensure_index(false);
        let index = self.index.as_ref().expect("an index was just built");
        HistoryIdsResult {
            generated_at: self.now(),
            session_ids: index
                .entries
                .iter()
                .map(|entry| entry.session_id.clone())
                .collect(),
            total: index.entries.len() as u64,
            list_ms: index.list_ms,
            warnings: index.warnings,
        }
    }

    /// One past session as a frozen tree, or `None` for an id nobody has. Parses on the first
    /// call and whenever the transcript **or any of its subagent files** changed size or
    /// mtime since; otherwise the cache answers with the same object.
    pub fn open(&mut self, session_id: &str) -> Option<Arc<History>> {
        self.ensure_index(false);
        let mut entry = self.lookup(session_id);
        if entry.is_none() {
            // The session may have been written since the index was built.
            self.ensure_index(true);
            entry = self.lookup(session_id);
        }
        let entry = entry?;

        let key = cache_key(&entry);
        if let Some(at) = self.cache.iter().position(|(k, _)| *k == key) {
            self.counters.cache_hits += 1;
            // Re-inserted as the most recently used.
            let hit = self.cache.remove(at);
            let history = Arc::clone(&hit.1);
            self.cache.push(hit);
            return Some(history);
        }

        self.counters.cache_misses += 1;
        let history = Arc::new(self.parse(&entry));
        self.cache.push((key, Arc::clone(&history)));
        while self.cache.len() > self.options.cache_limit {
            self.cache.remove(0);
            self.counters.evictions += 1;
        }
        Some(history)
    }

    fn lookup(&self, session_id: &str) -> Option<IndexEntry> {
        let index = self.index.as_ref()?;
        index
            .by_session_id
            .get(session_id)
            .map(|&at| index.entries[at].clone())
    }

    /// A listing row: directory facts, plus the parse cache when it has this one.
    fn summary_of(&self, entry: &IndexEntry) -> HistorySummary {
        let key = cache_key(entry);
        let cached = self
            .cache
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, history)| history);
        let mut summary = HistorySummary {
            session_id: entry.session_id.clone(),
            project: entry.project.clone(),
            transcript_bytes: entry.transcript_bytes,
            last_write_at: entry.last_write_at,
            agent_count: entry.agent_count,
            hydrated: cached.is_some(),
            ..HistorySummary::default()
        };
        if let Some(cached) = cached {
            // A parsed session knows its own agent count better than the directory did.
            summary.agent_count = Some(cached.agent_count);
            summary.first_write_at = cached.first_write_at;
            summary.duration_ms = cached.duration_ms;
            summary.model.clone_from(&cached.model);
            summary.tokens = cached.tokens;
            summary.tree_tokens = cached.tree_tokens;
        }
        summary
    }

    /* ------------------------------------------------------------ *
     * The directory walk
     * ------------------------------------------------------------ */

    fn ensure_index(&mut self, force: bool) {
        if !force {
            if let Some(index) = &self.index {
                if self.now() - index.built_at < self.options.index_ttl_ms {
                    return;
                }
            }
        }
        self.index = Some(self.build_index());
    }

    fn build_index(&mut self) -> Index {
        let started = self.now();
        self.counters.walks += 1;

        let projects: Vec<String> = match files::list_dir(&self.options.projects_dir) {
            Listing::Entries(entries) => entries
                .into_iter()
                .filter(|entry| entry.kind == EntryKind::Dir)
                .map(|entry| entry.name)
                .collect(),
            // No project store at all is the normal state of a fresh machine, and the
            // TypeScript's `catch` took an unreadable one the same way.
            Listing::Missing | Listing::Failed(_) => {
                let now = self.now();
                return Index {
                    entries: Vec::new(),
                    by_session_id: HashMap::new(),
                    warnings: 0,
                    built_at: started,
                    list_ms: js::max_zero(now - started),
                };
            }
        };

        let options = &self.options;
        let per_project = map_limit(&projects, options.concurrency, |slug| {
            scan_project(&options.projects_dir, slug, options)
        });

        let mut entries = Vec::new();
        let mut warnings = 0;
        for result in per_project {
            warnings += result.warnings;
            self.counters.stats += result.stats;
            entries.extend(result.entries);
        }
        // Newest write first; a tie by id. Two copies of one id with one mtime (the same
        // session copied between projects, to the millisecond) keep the walk's order, where
        // the TypeScript's comparator answered 1 both ways and left it to the sort.
        entries.sort_by(|a: &IndexEntry, b: &IndexEntry| {
            b.last_write_at
                .partial_cmp(&a.last_write_at)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| cmp_utf16(&a.session_id, &b.session_id))
        });

        // The most recently written copy of an id wins.
        let mut by_session_id = HashMap::new();
        for (at, entry) in entries.iter().enumerate() {
            by_session_id.entry(entry.session_id.clone()).or_insert(at);
        }

        let now = self.now();
        Index {
            entries,
            by_session_id,
            warnings,
            built_at: started,
            list_ms: js::max_zero(now - started),
        }
    }

    /* ------------------------------------------------------------ *
     * The frozen tree
     * ------------------------------------------------------------ */

    fn parse(&mut self, entry: &IndexEntry) -> History {
        self.counters.parses += 1;
        self.counters.file_reads += 1;
        let extract = self.extract_options;
        let session = read_transcript(&entry.transcript, extract);
        let mut bytes_read = session.bytes_read;

        let paths = session_transcript_paths(&entry.project_dir, &entry.session_id);
        let scan = read_subagents_dir(&paths.subagents_dir);

        self.counters.file_reads += scan.transcripts.len() as u64;
        let agent_reads = map_limit(&scan.transcripts, self.options.concurrency, |file| {
            (file.agent_id.clone(), read_transcript(&file.file, extract))
        });

        let mut activity: HashMap<String, AgentActivity> = HashMap::new();
        let mut bridges: HashMap<String, AgentBridge> = session.stats.agent_bridges().clone();
        for (agent_id, read) in &agent_reads {
            bytes_read += read.bytes_read;
            for (id, bridge) in read.stats.agent_bridges() {
                bridges.insert(id.clone(), bridge.clone());
            }
            let stats = &read.stats;
            activity.insert(
                agent_id.clone(),
                AgentActivity {
                    tool_calls: Some(stats.tool_calls()),
                    tokens: stats.tokens().map(TokenTotals::to_session_tokens),
                    effort: stats.effort().map(str::to_owned),
                    model: stats.model().map(str::to_owned),
                    started_at: stats.started_at(),
                    last_event_at: stats.last_event_at(),
                    last_write_at: read.last_write_at,
                    last_line_type: stats.last_line_type(),
                    // The brief, under the same gate: absent unless task text is on.
                    task: stats.first_task().map(str::to_owned),
                    pending_tool_use: Some(stats.pending_tool_use()),
                    current_tool: None,
                },
            );
        }

        // A finished session cannot gain another line, so every agent under it is done by
        // construction. The clock is the session's last write, not now: a tree opened
        // tomorrow reads the same as one opened today.
        let frozen_now = session
            .last_write_at
            .or_else(|| session.stats.last_event_at())
            .unwrap_or_else(|| self.now());
        let tree = build_agent_tree(&BuildAgentTreeOptions {
            session_id: &entry.session_id,
            metas: &scan.metas,
            activity: &activity,
            bridges: &bridges,
            now: frozen_now,
            running_window_ms: None,
            quiet_ms: None,
            session_gone: true,
            // Prose is built only where somebody has said it may be read.
            omit_description: !self.extract_options.task_text,
        });

        let stats = &session.stats;
        let tokens = stats.tokens();
        let mut all_tokens = vec![tokens];
        all_tokens.extend(agent_reads.iter().map(|(_, read)| read.stats.tokens()));

        History {
            session_id: entry.session_id.clone(),
            project: entry.project.clone(),
            cwd: None,
            first_write_at: stats.started_at(),
            last_write_at: Some(entry.last_write_at),
            duration_ms: match (stats.started_at(), stats.last_event_at()) {
                (Some(first), Some(last)) => Some(js::max_zero(last - first)),
                _ => None,
            },
            model: stats.model().map(str::to_owned),
            effort: stats.effort().map(str::to_owned),
            task: stats.last_task().map(str::to_owned),
            tokens: tokens.map(TokenTotals::to_session_tokens),
            tree_tokens: add_totals(&all_tokens).map(TokenTotals::to_session_tokens),
            tool_calls: Some(stats.tool_calls()),
            agent_count: tree.agents.len() as u64,
            agents: tree.agents,
            roots: tree.roots,
            orphans: tree.orphans,
            dedupe_fallbacks: stats.dedupe_fallbacks()
                + agent_reads
                    .iter()
                    .map(|(_, read)| read.stats.dedupe_fallbacks())
                    .sum::<u64>(),
            bytes_read,
        }
    }
}

/// Path, size and mtime of the transcript, plus the shape of `subagents/` beside it.
fn cache_key(entry: &IndexEntry) -> String {
    format!(
        "{}|{}|{}|{}",
        entry.transcript.to_string_lossy(),
        entry.transcript_bytes,
        js::number_to_string(entry.last_write_at),
        entry.agents_signature.as_deref().unwrap_or("-")
    )
}

/// One `~/.claude/projects/<slug>`: its transcripts and their subagent counts.
fn scan_project(projects_dir: &Path, slug: &str, options: &HistoryScannerOptions) -> ProjectScan {
    let project_dir = projects_dir.join(slug);
    let names = match files::list_dir(&project_dir) {
        Listing::Entries(entries) => entries,
        Listing::Missing | Listing::Failed(_) => {
            return ProjectScan {
                entries: Vec::new(),
                warnings: 1,
                stats: 0,
            };
        }
    };

    let project = project_display_for(slug, &options.home, options.platform);
    let mut transcripts: Vec<String> = Vec::new();
    let mut session_dirs: HashSet<String> = HashSet::new();
    for entry in names {
        match entry.kind {
            EntryKind::File if entry.name.ends_with(".jsonl") => {
                transcripts.push(entry.name[..entry.name.len() - ".jsonl".len()].to_owned());
            }
            EntryKind::Dir => {
                session_dirs.insert(entry.name);
            }
            _ => {}
        }
    }

    let rows = map_limit(&transcripts, options.concurrency, |session_id| {
        let paths = session_transcript_paths(&project_dir, session_id);
        let mut stats = 1u64;
        // Removed between the listing and the stat: Claude Code's own cleanup.
        let Stat::Found(info) = files::stat(&paths.transcript) else {
            return (None, stats);
        };
        let mut row = IndexEntry {
            session_id: session_id.clone(),
            project: project.clone(),
            project_dir: project_dir.clone(),
            transcript: paths.transcript.clone(),
            transcript_bytes: info.size,
            last_write_at: info.mtime_ms.unwrap_or(0.0),
            agent_count: None,
            agents_signature: None,
        };
        // A directory listing and a `stat` each, never a file read.
        if session_dirs.contains(session_id) {
            if let Listing::Entries(entries) = files::list_dir(&paths.subagents_dir) {
                let names: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
                row.agent_count = Some(
                    names
                        .iter()
                        .filter(|name| name.starts_with("agent-") && name.ends_with(".meta.json"))
                        .count() as u64,
                );
                let (signature, stated) = agents_signature(&paths.subagents_dir, &names);
                stats += stated;
                row.agents_signature = signature;
            }
        }
        (Some(row), stats)
    });

    let mut out = ProjectScan {
        entries: Vec::new(),
        warnings: 0,
        stats: 0,
    };
    for (row, stats) in rows {
        out.stats += stats;
        out.entries.extend(row);
    }
    out
}

/// What `subagents/` looks like right now: how many files the tree is built from, their
/// bytes together, and the newest write among them. Returns the `stat` calls it made.
fn agents_signature(subagents_dir: &Path, names: &[String]) -> (Option<String>, u64) {
    let mut tracked: Vec<&String> = names
        .iter()
        .filter(|name| {
            name.starts_with("agent-") && (name.ends_with(".jsonl") || name.ends_with(".meta.json"))
        })
        .collect();
    if tracked.is_empty() {
        return (None, 0);
    }
    tracked.sort_by(|a, b| cmp_utf16(a, b));
    let mut bytes: u64 = 0;
    let mut newest: f64 = 0.0;
    for name in &tracked {
        // Removed between the listing and the stat: skipped.
        if let Stat::Found(info) = files::stat(&subagents_dir.join(name)) {
            bytes += info.size;
            if let Some(mtime) = info.mtime_ms {
                if mtime > newest {
                    newest = mtime;
                }
            }
        }
    }
    (
        Some(format!(
            "{}:{bytes}:{}",
            tracked.len(),
            js::number_to_string(newest)
        )),
        tracked.len() as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_limit_keeps_item_order_on_any_number_of_threads() {
        let items: Vec<u32> = (0..37).collect();
        for limit in [0, 1, 2, 4, 64] {
            assert_eq!(
                map_limit(&items, limit, |n| n * 2),
                items.iter().map(|n| n * 2).collect::<Vec<_>>()
            );
        }
        assert!(map_limit(&Vec::<u32>::new(), 4, |n| *n).is_empty());
    }

    #[test]
    fn the_limits_are_the_shipped_ones() {
        assert_eq!(DEFAULT_CONCURRENCY, 4);
        assert_eq!(DEFAULT_CACHE_LIMIT, 50);
        assert_eq!(DEFAULT_PAGE_SIZE, 50);
        assert_eq!(MAX_PAGE_SIZE, 500);
        assert_eq!(DEFAULT_INDEX_TTL_MS, 2000.0);
        assert_eq!(READ_SLICE_BYTES, 4 * 1024 * 1024);
    }
}
