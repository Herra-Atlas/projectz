//! Aggregate usage figures for the statistics page.
//!
//! The page reports across every conversation, so the numbers are computed in SQL
//! rather than by loading sessions into the frontend. Token columns live on
//! `messages` (written by migration 3) and tool calls are identifiable by role.
//!
//! Timestamps are ISO-8601 strings (`new Date().toISOString()`), which sort
//! lexicographically. That lets SQLite group by a date prefix with `substr`
//! instead of a date function, and it avoids bucketing entirely for the
//! whole-range totals, which are single-row aggregates.

use rusqlite::{params, Connection};
use serde::Serialize;

/// Row of the token time series, one per bucket, oldest first.
#[derive(Serialize, Clone, Debug)]
pub struct TokenBucket {
    /// Bucket start as an ISO date, e.g. `2026-10-01`.
    pub bucket: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    /// Calls made to a model in this bucket, tool rounds included.
    pub requests: i64,
}

/// One conversation's contribution, used for the per-model and activity figures.
#[derive(Serialize, Clone, Debug)]
pub struct SessionUsage {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub message_count: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    /// The conversation size when its latest reply started, in tokens.
    ///
    /// Read from the latest assistant message rather than summed: the
    /// conversations table shows where the context stood, not what it spent.
    pub context_tokens: i64,
}

/// A model (or local alias) with the replies it produced.
#[derive(Serialize, Clone, Debug)]
pub struct ModelUsage {
    pub model_id: String,
    pub provider_id: String,
    pub replies: i64,
    /// Calls to this model, which is more than `replies` once tools are used.
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// One model's tokens in one bucket, for the per-model series.
#[derive(Serialize, Clone, Debug)]
pub struct ModelBucket {
    pub bucket: String,
    pub model_id: String,
    pub provider_id: String,
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// One tool, as the agent's own steps recorded it.
///
/// Counted from `messages.activity_json` rather than from message rows: a tool
/// call is a step inside a reply, not a turn, which is why the old "searches"
/// figure was always zero. `cached` and `failed` are the two things worth
/// separating — a cached call costs nothing and a failed one cost a round.
#[derive(Serialize, Clone, Debug)]
pub struct ToolUsage {
    pub tool: String,
    pub calls: i64,
    pub cached: i64,
    pub failed: i64,
}

/// Everything the statistics page renders, for one timeframe.
#[derive(Serialize, Clone, Debug)]
pub struct UsageReport {
    pub range: String,
    /// Inclusive lower bound as an ISO date, matching `bucket` granularity.
    pub since: String,
    pub sessions: i64,
    pub user_messages: i64,
    pub assistant_messages: i64,
    pub searches: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    /// Calls made to a model over the period, tool rounds included. One reply
    /// that ran three tools is four requests.
    pub requests: i64,
    /// Prompt tokens the provider reported as served from its cache, over the
    /// period.
    pub cached_tokens: i64,
    /// The prompt tokens those figures were measured against. Not the period's
    /// whole `prompt_tokens`: only the replies that reported a cache figure at
    /// all contribute, so dividing one by the other is a like-for-like ratio.
    pub cache_prompt_tokens: i64,
    /// How many replies reported a cache figure. Zero means the figure is
    /// unknown rather than zero, and the page must not present a rate at all.
    pub cache_reported_replies: i64,
    /// Per-bucket token series, oldest first. Empty when the range has no data.
    pub timeline: Vec<TokenBucket>,
    /// Sessions with their own figures, newest first.
    pub session_usage: Vec<SessionUsage>,
    /// Models with their own figures, busiest first.
    pub models: Vec<ModelUsage>,
    /// Per-model, per-bucket tokens, for the model series view.
    ///
    /// Covers only `MODEL_SERIES_LIMIT` busiest models. A gateway reporting
    /// several hundred models would otherwise produce a chart no one can read,
    /// and the tail contributes a share small enough that the aggregate view it
    /// is compared against is unchanged by dropping it.
    pub model_timeline: Vec<ModelBucket>,
    /// What taste spent over the period, from its own run table.
    ///
    /// Kept apart from the conversation figures: a learning run is not a
    /// conversation, and a total that quietly included it would answer a
    /// different question.
    pub taste_prompt_tokens: i64,
    pub taste_completion_tokens: i64,
    pub taste_total_tokens: i64,
    /// How many learning runs were attempted. Counted rather than derived, because
    /// a run whose model reported nothing still happened.
    pub taste_runs: i64,
    /// Taste's models with their own figures, busiest first.
    pub taste_models: Vec<ModelUsage>,
    /// Taste's per-model, per-bucket tokens, for the taste series view.
    pub taste_timeline: Vec<ModelBucket>,
    /// What the OpenAI-compatible endpoint spent over the period.
    ///
    /// Kept apart from the conversation figures for the same reason taste's are:
    /// these are requests exchanged with a client, not conversations anyone can
    /// open, and a total that quietly included them would answer a different
    /// question.
    pub api_prompt_tokens: i64,
    pub api_completion_tokens: i64,
    pub api_total_tokens: i64,
    /// How many requests the endpoint answered. Counted rather than derived,
    /// because a failed request still happened and spent the machine's time.
    pub api_requests: i64,
    /// The API's models with their own figures, busiest first.
    pub api_models: Vec<ModelUsage>,
    /// The API's per-model, per-bucket tokens, for its series view.
    pub api_timeline: Vec<ModelBucket>,
    /// Tool calls made in the period, busiest first, counted from the steps the
    /// run recorded rather than from message rows.
    pub tools: Vec<ToolUsage>,
    /// The headline figures for the period immediately before this one.
    ///
    /// Carried so the figure row can say what each number did against the
    /// equivalent period, which is the second line of a card. Only totals: the
    /// page draws one comparison per card, so a timeline or a breakdown would be
    /// computed and never read.
    pub previous: PreviousUsage,
}

/// The same headline figures, over the period before the one on screen.
///
/// Every field is a total the figure row compares against. `Default` is what an
/// unknown previous period looks like, so the frontend reads zeroes rather than
/// having to tell "no comparison" apart from a missing field.
#[derive(Serialize, Clone, Debug, Default)]
pub struct PreviousUsage {
    pub sessions: i64,
    pub user_messages: i64,
    pub assistant_messages: i64,
    pub searches: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
    /// Cache figures, so the hit-rate card's change is measured exactly the way
    /// the rate itself is: over the replies that reported a figure at all.
    pub cached_tokens: i64,
    pub cache_prompt_tokens: i64,
    pub cache_reported_replies: i64,
    pub taste_total_tokens: i64,
    /// Distinct model/provider pairs, matching what `models.len()` counts for
    /// the current period. Grouped the same way, so the two are comparable.
    pub models: i64,
}

/// How many models the per-model series plots.
///
/// A constant rather than a parameter because the number is a readability
/// limit, not a query: past roughly this many lines a chart stops being read at
/// all. Interpolated into the `LIMIT`, so it is a literal from this module and
/// never anything a caller supplied.
const MODEL_SERIES_LIMIT: usize = 6;

/// One reply's request count, read from the run's own metrics.
///
/// The run loop counts a request every time it calls the model, so a reply that
/// ran tools reports more than one. The JSON column is read rather than a real
/// one because this figure arrived after the schema's last migration and a
/// counter that only ever grows does not justify one. A reply written before the
/// counter existed made at least one request, so `COALESCE(..., 1)` is exact for
/// a single-request reply and an undercount only for an old tool-heavy one.
const REPLY_REQUESTS: &str =
    "COALESCE(CAST(json_extract(metrics_json,'$.requests') AS INTEGER), 1)";

/// What a reply **spent** on input, falling back to its last round for rows
/// written before the spend was recorded.
///
/// `prompt_tokens` is the final round's figure. A tool-using reply re-sends the
/// whole conversation on every round, so the sum is several times the last one --
/// and it is the figure a "total tokens" card means. The columns are written
/// beside `prompt_tokens` from the same metrics (see `save_chat_session`), so an
/// aggregate reads integers rather than parsing a JSON blob per row.
const REPLY_PROMPT_TOKENS: &str = "COALESCE(used_prompt_tokens, prompt_tokens)";

/// The output half of the same question.
const REPLY_COMPLETION_TOKENS: &str = "COALESCE(used_completion_tokens, completion_tokens)";

/// Counts a column that may be NULL, treating NULL as zero so a conversation
/// that never reported tokens contributes a zero rather than dropping out.
fn sum_or_zero(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<i64> {
    row.get::<_, Option<i64>>(index)
        .map(|value| value.unwrap_or(0))
}

/// The headline figures for the window `[previous_since, since)`.
///
/// The upper bound is exclusive and the lower one inclusive, so the two windows
/// tile without counting a day twice: the last day of the previous period is the
/// day before the first day of the current one.
///
/// Only the totals `PreviousUsage` carries are read, in four queries rather than
/// one per figure. The cache columns are read the way the current period reads
/// them -- over replies that reported a figure -- because a rate divided by the
/// period's whole prompt would not be comparable with the rate beside it.
fn previous_usage(
    connection: &Connection,
    previous_since: &str,
    since: &str,
) -> Result<PreviousUsage, String> {
    let sessions = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions
             WHERE created_at >= ?1 AND created_at < ?2",
            params![previous_since, since],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| error.to_string())?;

    let (
        user_messages,
        assistant_messages,
        searches,
        prompt_tokens,
        completion_tokens,
        requests,
        cached_tokens,
        cache_prompt_tokens,
        cache_reported_replies,
    ) = connection
        .query_row(
            &format!(
                "SELECT
                     COALESCE(SUM(role = 'user'), 0),
                     COALESCE(SUM(role = 'assistant'), 0),
                     COALESCE(SUM(role = 'tool'), 0),
                     COALESCE(SUM({REPLY_PROMPT_TOKENS}), 0),
                     COALESCE(SUM({REPLY_COMPLETION_TOKENS}), 0),
                     COALESCE(SUM(CASE WHEN role = 'assistant' THEN {REPLY_REQUESTS} ELSE 0 END), 0),
                     COALESCE(SUM(cached_tokens), 0),
                     COALESCE(SUM(CASE WHEN cached_tokens IS NOT NULL THEN prompt_tokens ELSE 0 END), 0),
                     COALESCE(SUM(cached_tokens IS NOT NULL), 0)
                 FROM messages
                 WHERE created_at >= ?1 AND created_at < ?2"
            ),
            params![previous_since, since],
            |row| {
                Ok((
                    sum_or_zero(row, 0)?,
                    sum_or_zero(row, 1)?,
                    sum_or_zero(row, 2)?,
                    sum_or_zero(row, 3)?,
                    sum_or_zero(row, 4)?,
                    sum_or_zero(row, 5)?,
                    sum_or_zero(row, 6)?,
                    sum_or_zero(row, 7)?,
                    sum_or_zero(row, 8)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    // Grouped by model *and* provider, which is the pair `models` holds for the
    // current period: the same model name behind two providers is two rows
    // there, so it has to be two here for the comparison to mean anything.
    let models = connection
        .query_row(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM messages
                 WHERE created_at >= ?1 AND created_at < ?2
                       AND model_id IS NOT NULL AND role = 'assistant'
                 GROUP BY model_id, provider_id
             )",
            params![previous_since, since],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| error.to_string())?;

    let (taste_prompt_tokens, taste_completion_tokens) = connection
        .query_row(
            "SELECT COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0)
             FROM taste_runs
             WHERE started_at >= ?1 AND started_at < ?2",
            params![previous_since, since],
            |row| Ok((sum_or_zero(row, 0)?, sum_or_zero(row, 1)?)),
        )
        .map_err(|error| error.to_string())?;

    Ok(PreviousUsage {
        sessions,
        user_messages,
        assistant_messages,
        searches,
        prompt_tokens,
        completion_tokens,
        total_tokens: prompt_tokens + completion_tokens,
        requests,
        cached_tokens,
        cache_prompt_tokens,
        cache_reported_replies,
        taste_total_tokens: taste_prompt_tokens + taste_completion_tokens,
        models,
    })
}

/// Builds a report for activity on or after `since`.
///
/// `since` is an ISO date (`YYYY-MM-DD`). Bucketing happens in the timeline
/// query only, so the caller picks the bucket width through `bucket_sql`.
///
/// `previous_since` is the start of the equivalent period immediately before
/// `since`, or `None` when there is nothing to compare against. It comes from
/// the same timeframe table as `since`, so both windows are the same length by
/// construction rather than by two calculations agreeing.
///
/// Almost every figure is read from a real column. `save_chat_session` writes
/// each reply's spend into `messages.used_prompt_tokens` /
/// `messages.used_completion_tokens` (and its last round into `prompt_tokens` /
/// `completion_tokens`) and maintains the same spend on the `sessions` rollup, so
/// each aggregate is a numeric sum SQLite can serve from the `created_at` index.
/// The spend, not the last round's context, is what a token total means: a
/// tool-using reply re-sends the conversation on every round. Two exceptions read
/// JSON, both for figures that have no column: `requests` (the run's own count of
/// calls, see `REPLY_REQUESTS`) and the tool calls in `activity_json`, which are
/// steps inside a reply rather than turns.
pub fn build_report(
    connection: &Connection,
    since: &str,
    previous_since: Option<&str>,
    range: &str,
    bucket_sql: &str,
) -> Result<UsageReport, String> {
    let sessions = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE created_at >= ?1",
            params![since],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| error.to_string())?;

    // Activity and search counts come from `messages`, which inherits the
    // parent's `updated_at`, so the filter is on that same column.
    let (user_messages, assistant_messages, searches) = connection
        .query_row(
            "SELECT
                 COALESCE(SUM(role = 'user'), 0),
                 COALESCE(SUM(role = 'assistant'), 0),
                 COALESCE(SUM(role = 'tool'), 0)
             FROM messages WHERE created_at >= ?1",
            params![since],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    // Requests are summed only over replies: a user message and a tool row are
    // not calls to a model, and counting them would make the figure meaningless.
    let (prompt_tokens, completion_tokens, requests) = connection
        .query_row(
            &format!(
                "SELECT COALESCE(SUM({REPLY_PROMPT_TOKENS}), 0),
                        COALESCE(SUM({REPLY_COMPLETION_TOKENS}), 0),
                        COALESCE(SUM(CASE WHEN role = 'assistant' THEN {REPLY_REQUESTS} ELSE 0 END), 0)
                 FROM messages WHERE created_at >= ?1"
            ),
            params![since],
            |row| {
                Ok((
                    sum_or_zero(row, 0)?,
                    sum_or_zero(row, 1)?,
                    sum_or_zero(row, 2)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    // `bucket_sql` is supplied by the caller rather than interpolated from
    // user input, so there is no untrusted string in this query.
    //
    // Only replies that actually reported usage are plotted, which is what
    // `completion_tokens IS NOT NULL` selects: a user message and a reply that
    // failed or was stopped leave the column empty.
    let mut timeline_statement = connection
        .prepare(&format!(
            "SELECT {bucket_sql} AS bucket,
                    COALESCE(SUM({REPLY_PROMPT_TOKENS}), 0),
                    COALESCE(SUM({REPLY_COMPLETION_TOKENS}), 0),
                    COALESCE(SUM(CASE WHEN role = 'assistant' THEN {REPLY_REQUESTS} ELSE 0 END), 0)
             FROM messages
             WHERE created_at >= ?1 AND {REPLY_COMPLETION_TOKENS} IS NOT NULL
             GROUP BY bucket ORDER BY bucket ASC"
        ))
        .map_err(|error| error.to_string())?;
    let timeline = timeline_statement
        .query_map(params![since], |row| {
            Ok(TokenBucket {
                bucket: row.get(0)?,
                prompt_tokens: sum_or_zero(row, 1)?,
                completion_tokens: sum_or_zero(row, 2)?,
                requests: sum_or_zero(row, 3)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // Cache hits, reported as two figures and not one rate.
    //
    // `cached_tokens IS NOT NULL` is the whole query, because the column is NULL
    // when a provider reported no cache figure at all. Folding those into either
    // side of a ratio is the mistake this avoids: "the provider did not say" and
    // "the provider cached nothing" are different facts, and averaging them
    // together reports a hit rate nobody achieved. So only replies that said
    // something are counted, and `cache_reported_replies` says how many that was
    // -- a hit rate over two replies is not the same claim as one over two
    // hundred.
    let (cached_tokens, cache_prompt_tokens, cache_reported_replies) = connection
        .query_row(
            "SELECT COALESCE(SUM(cached_tokens), 0),
                    COALESCE(SUM(prompt_tokens), 0),
                    COUNT(*)
             FROM messages
             WHERE created_at >= ?1 AND cached_tokens IS NOT NULL",
            params![since],
            |row| {
                Ok((
                    sum_or_zero(row, 0)?,
                    sum_or_zero(row, 1)?,
                    sum_or_zero(row, 2)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    // Token totals come from the `sessions` rollup rather than a join and sum
    // over `messages`, so this reads one row per conversation. The message
    // count still needs the join because it has no denormalised column.
    let mut session_statement = connection
        .prepare(
            "SELECT s.id, s.title, s.created_at,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id),
                    COALESCE(s.prompt_tokens, 0),
                    COALESCE(s.completion_tokens, 0),
                    COALESCE((
                        SELECT CASE
                            WHEN m.metrics_json IS NOT NULL
                                 AND json_valid(m.metrics_json)
                                 AND json_extract(m.metrics_json, '$.context_tokens') IS NOT NULL
                            THEN CAST(json_extract(m.metrics_json, '$.context_tokens') AS INTEGER)
                            ELSE COALESCE(m.prompt_tokens, 0)
                        END
                        FROM messages m
                        WHERE m.session_id = s.id AND m.role = 'assistant'
                        ORDER BY m.created_at DESC, m.rowid DESC
                        LIMIT 1
                    ), 0)
             FROM sessions s
             WHERE s.created_at >= ?1
             ORDER BY s.created_at DESC",
        )
        .map_err(|error| error.to_string())?;
    let session_usage = session_statement
        .query_map(params![since], |row| {
            Ok(SessionUsage {
                id: row.get(0)?,
                title: row.get(1)?,
                created_at: row.get(2)?,
                message_count: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
                context_tokens: sum_or_zero(row, 6)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    let mut model_statement = connection
        .prepare(&format!(
            "SELECT model_id, COALESCE(provider_id, ''), COUNT(*),
                    COALESCE(SUM({REPLY_REQUESTS}), 0),
                    COALESCE(SUM({REPLY_PROMPT_TOKENS}), 0),
                    COALESCE(SUM({REPLY_COMPLETION_TOKENS}), 0)
             FROM messages
             WHERE created_at >= ?1 AND model_id IS NOT NULL AND role = 'assistant'
             GROUP BY model_id, provider_id
             ORDER BY COUNT(*) DESC"
        ))
        .map_err(|error| error.to_string())?;
    let models = model_statement
        .query_map(params![since], |row| {
            Ok(ModelUsage {
                model_id: row.get(0)?,
                provider_id: row.get(1)?,
                replies: sum_or_zero(row, 2)?,
                requests: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // The same series as `timeline`, split by model, for the view that plots one
    // line per model instead of two totals.
    //
    // The busiest models are chosen in its own subquery rather than by trimming
    // `models`, because a model can be quiet in one bucket and loud in another;
    // picking by total usage keeps the models worth drawing and drops the long
    // tail of one-reply experiments that would otherwise each claim a colour.
    let mut model_timeline_statement = connection
        .prepare(&format!(
            "SELECT {bucket_sql} AS bucket, model_id, COALESCE(provider_id, ''),
                    COALESCE(SUM({REPLY_REQUESTS}), 0),
                    COALESCE(SUM({REPLY_PROMPT_TOKENS}), 0),
                    COALESCE(SUM({REPLY_COMPLETION_TOKENS}), 0)
             FROM messages
             WHERE created_at >= ?1
                   AND model_id IS NOT NULL
                   AND role = 'assistant'
                   AND {REPLY_COMPLETION_TOKENS} IS NOT NULL
                   AND model_id IN (
                       SELECT model_id FROM messages
                       WHERE created_at >= ?1
                             AND model_id IS NOT NULL AND role = 'assistant'
                       GROUP BY model_id
                       ORDER BY SUM(COALESCE({REPLY_COMPLETION_TOKENS}, 0)) DESC
                       LIMIT {model_series_limit}
                   )
             GROUP BY bucket, model_id, provider_id
             ORDER BY bucket ASC",
            model_series_limit = MODEL_SERIES_LIMIT,
        ))
        .map_err(|error| error.to_string())?;
    let model_timeline = model_timeline_statement
        .query_map(params![since], |row| {
            Ok(ModelBucket {
                bucket: row.get(0)?,
                model_id: row.get(1)?,
                provider_id: row.get(2)?,
                requests: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // Taste's own figures, from its run history. A run that was skipped or failed
    // before reaching a model still counts as a run, but contributes no model row
    // and no tokens; filtering on `model_id IS NOT NULL` keeps the model
    // breakdown honest without hiding the attempt from the count.
    let (taste_prompt_tokens, taste_completion_tokens, taste_runs) = connection
        .query_row(
            "SELECT COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0),
                    COUNT(*)
             FROM taste_runs WHERE started_at >= ?1",
            params![since],
            |row| {
                Ok((
                    sum_or_zero(row, 0)?,
                    sum_or_zero(row, 1)?,
                    sum_or_zero(row, 2)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    let mut taste_model_statement = connection
        .prepare(
            "SELECT model_id, COALESCE(provider_id, ''), COUNT(*),
                    COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0)
             FROM taste_runs
             WHERE started_at >= ?1 AND model_id IS NOT NULL
             GROUP BY model_id, provider_id
             ORDER BY COUNT(*) DESC",
        )
        .map_err(|error| error.to_string())?;
    let taste_models = taste_model_statement
        .query_map(params![since], |row| {
            Ok(ModelUsage {
                model_id: row.get(0)?,
                provider_id: row.get(1)?,
                replies: sum_or_zero(row, 2)?,
                // One learning run is one request; there is no tool loop to add
                // rounds to it.
                requests: sum_or_zero(row, 2)?,
                prompt_tokens: sum_or_zero(row, 3)?,
                completion_tokens: sum_or_zero(row, 4)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // `bucket_sql` names `created_at`, which is the column every other table in
    // this report uses. Taste's runs name theirs `started_at`, so the subquery
    // gives it the same name rather than maintaining a second bucket vocabulary
    // that could group one table differently from another.
    let mut taste_timeline_statement = connection
        .prepare(&format!(
            "SELECT {bucket_sql} AS bucket, model_id, COALESCE(provider_id, ''),
                    COUNT(*),
                    COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0)
             FROM (
                 SELECT started_at AS created_at, model_id, provider_id,
                        prompt_tokens, completion_tokens
                 FROM taste_runs
                 WHERE started_at >= ?1 AND model_id IS NOT NULL
             )
             GROUP BY bucket, model_id, provider_id
             ORDER BY bucket ASC"
        ))
        .map_err(|error| error.to_string())?;
    let taste_timeline = taste_timeline_statement
        .query_map(params![since], |row| {
            Ok(ModelBucket {
                bucket: row.get(0)?,
                model_id: row.get(1)?,
                provider_id: row.get(2)?,
                requests: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // What the OpenAI-compatible endpoint spent, from its own table.
    //
    // Apart from the conversation figures for the same reason taste's are: these
    // are requests exchanged with a client, not conversations anyone can open, and
    // a total that quietly folded them in would answer a different question. A
    // failed request still counts as a request and contributes no tokens; it did
    // happen, and a run of failures is what a reader wants to see.
    let (api_prompt_tokens, api_completion_tokens, api_requests) = connection
        .query_row(
            "SELECT COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0),
                    COUNT(*)
             FROM api_usage WHERE created_at >= ?1",
            params![since],
            |row| {
                Ok((
                    sum_or_zero(row, 0)?,
                    sum_or_zero(row, 1)?,
                    sum_or_zero(row, 2)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;

    let mut api_model_statement = connection
        .prepare(
            "SELECT model_id, COALESCE(provider_id, ''), COUNT(*),
                    COUNT(*),
                    COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0)
             FROM api_usage
             WHERE created_at >= ?1 AND model_id <> ''
             GROUP BY model_id, provider_id
             ORDER BY COUNT(*) DESC",
        )
        .map_err(|error| error.to_string())?;
    let api_models = api_model_statement
        .query_map(params![since], |row| {
            Ok(ModelUsage {
                model_id: row.get(0)?,
                provider_id: row.get(1)?,
                replies: sum_or_zero(row, 2)?,
                // One call, one request: this surface has no tool loop to add
                // rounds to a reply, so replies and requests are the same count.
                requests: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // This table already names its stamp `created_at`, so `bucket_sql` applies
    // unchanged -- no subquery, unlike taste's `started_at`.
    let mut api_timeline_statement = connection
        .prepare(&format!(
            "SELECT {bucket_sql} AS bucket, model_id, COALESCE(provider_id, ''),
                    COUNT(*),
                    COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0)
             FROM api_usage
             WHERE created_at >= ?1 AND model_id <> ''
             GROUP BY bucket, model_id, provider_id
             ORDER BY bucket ASC"
        ))
        .map_err(|error| error.to_string())?;
    let api_timeline = api_timeline_statement
        .query_map(params![since], |row| {
            Ok(ModelBucket {
                bucket: row.get(0)?,
                model_id: row.get(1)?,
                provider_id: row.get(2)?,
                requests: sum_or_zero(row, 3)?,
                prompt_tokens: sum_or_zero(row, 4)?,
                completion_tokens: sum_or_zero(row, 5)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // What the agent *did*, as opposed to what it cost.
    //
    // A tool call is a step inside a reply, not a message row, so this reads the
    // steps the run stored. `json_each` walks `activity_json` in SQL and returns
    // one row per step; `kind = 'tool'` selects the calls. Only rows inside the
    // period are read, by the same date prefix every other query uses.
    //
    // `cached` and `failed` are kept apart because they mean different things: a
    // cached call was answered without work, a failed one cost a round and
    // produced nothing.
    let mut tool_statement = connection
        .prepare(
            "SELECT json_extract(step.value, '$.tool') AS tool,
                    COUNT(*),
                    COALESCE(SUM(json_extract(step.value, '$.cached') = 1), 0),
                    COALESCE(SUM(json_extract(step.value, '$.failed') = 1), 0)
             FROM messages AS message, json_each(message.activity_json) AS step
             WHERE message.created_at >= ?1
                   AND json_extract(step.value, '$.kind') = 'tool'
                   AND json_extract(step.value, '$.tool') IS NOT NULL
             GROUP BY tool
             ORDER BY COUNT(*) DESC",
        )
        .map_err(|error| error.to_string())?;
    let tools = tool_statement
        .query_map(params![since], |row| {
            Ok(ToolUsage {
                tool: row.get(0)?,
                calls: sum_or_zero(row, 1)?,
                cached: sum_or_zero(row, 2)?,
                failed: sum_or_zero(row, 3)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    // The comparison window. Read once, after the figures it is compared
    // against, so a failed comparison query cannot half-fill a report.
    let previous = match previous_since {
        Some(start) => previous_usage(connection, start, since)?,
        None => PreviousUsage::default(),
    };

    Ok(UsageReport {
        range: range.to_string(),
        since: since.to_string(),
        sessions,
        user_messages,
        assistant_messages,
        searches,
        prompt_tokens,
        completion_tokens,
        total_tokens: prompt_tokens + completion_tokens,
        requests,
        cached_tokens,
        cache_prompt_tokens,
        cache_reported_replies,
        timeline,
        session_usage,
        models,
        model_timeline,
        taste_prompt_tokens,
        taste_completion_tokens,
        taste_total_tokens: taste_prompt_tokens + taste_completion_tokens,
        taste_runs,
        taste_models,
        taste_timeline,
        api_prompt_tokens,
        api_completion_tokens,
        api_total_tokens: api_prompt_tokens + api_completion_tokens,
        api_requests,
        api_models,
        api_timeline,
        tools,
        previous,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    /// Schema covering only what the report queries touch, matching the real
    /// columns `save_chat_session` writes: per-reply token counts and the reply's
    /// spend on `messages`, and the rollup on `sessions`.
    fn fixture() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (
                     id TEXT PRIMARY KEY,
                     title TEXT NOT NULL,
                     created_at TEXT NOT NULL,
                     prompt_tokens INTEGER,
                     completion_tokens INTEGER
                 );
                 CREATE TABLE messages (
                     id TEXT PRIMARY KEY,
                     session_id TEXT NOT NULL,
                     role TEXT NOT NULL,
                     created_at TEXT NOT NULL,
                     model_id TEXT,
                     provider_id TEXT,
                     prompt_tokens INTEGER,
                     completion_tokens INTEGER,
                     -- What the reply spent across every tool round. Nullable so a
                     -- row written before the column existed falls back to the
                     -- last round's figure above.
                     used_prompt_tokens INTEGER,
                     used_completion_tokens INTEGER,
                     -- Nullable with no default on purpose: NULL is how a row
                     -- records that the provider reported no cache figure, and a
                     -- default of 0 would turn an unknown into a fact. See
                     -- `cache_hits_ignore_replies_that_reported_no_figure`.
                     cached_tokens INTEGER,
                     -- The run's own metrics. `requests` lives here rather than in
                     -- a column: the counter arrived after the last migration and
                     -- is only ever read by this report.
                     metrics_json TEXT,
                     -- The steps behind a reply, which is where a tool call is
                     -- recorded. There is no `role = 'tool'` row to count.
                     activity_json TEXT
                 );
                 CREATE TABLE taste_runs (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     started_at TEXT NOT NULL,
                     finished_at TEXT,
                     status TEXT NOT NULL,
                     model_id TEXT,
                     provider_id TEXT,
                     prompt_tokens INTEGER,
                     completion_tokens INTEGER
                 );
                 -- The API surface's own table. `created_at` is the name the
                 -- report's `bucket_sql` already groups on, so its timeline needs
                 -- no second bucket vocabulary. `provider_id` is `''` for a local
                 -- model, matching what a local reply carries on `messages`.
                 CREATE TABLE api_usage (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     created_at TEXT NOT NULL,
                     key_id TEXT NOT NULL,
                     requested_model TEXT NOT NULL,
                     model_id TEXT NOT NULL,
                     provider_id TEXT NOT NULL DEFAULT '',
                     prompt_tokens INTEGER NOT NULL DEFAULT 0,
                     completion_tokens INTEGER NOT NULL DEFAULT 0,
                     cached_tokens INTEGER,
                     streamed INTEGER NOT NULL DEFAULT 0,
                     error TEXT
                 );",
            )
            .unwrap();
        connection
    }

    /// Adds one taste run, the way the learner records one.
    fn insert_taste(
        connection: &Connection,
        date: &str,
        model: Option<&str>,
        provider: &str,
        prompt: Option<i64>,
        completion: Option<i64>,
    ) {
        connection
            .execute(
                "INSERT INTO taste_runs
                   (started_at,status,model_id,provider_id,prompt_tokens,completion_tokens)
                 VALUES (?1,'completed',?2,?3,?4,?5)",
                params![date, model, provider, prompt, completion],
            )
            .unwrap();
    }

    /// **Taste's figures are its own too.** They never leak into the conversation
    /// totals, and a skipped run with no model still counts as an attempt while
    /// contributing no model row and no tokens.
    #[test]
    fn taste_usage_is_reported_apart_and_skipped_runs_still_count() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        insert_taste(
            &connection,
            "2026-10-01T11:00:00.000Z",
            Some("gpt-4o-mini"),
            "openai",
            Some(2_000),
            Some(150),
        );
        insert_taste(
            &connection,
            "2026-10-01T12:00:00.000Z",
            Some("gpt-4o-mini"),
            "openai",
            Some(1_800),
            Some(120),
        );
        // A skipped run: it happened, but no model answered.
        insert_taste(
            &connection,
            "2026-10-01T13:00:00.000Z",
            None,
            "",
            None,
            None,
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(
            report.total_tokens, 140,
            "conversation totals are untouched"
        );
        assert_eq!(report.taste_prompt_tokens, 3_800);
        assert_eq!(report.taste_completion_tokens, 270);
        assert_eq!(report.taste_total_tokens, 4_070);
        assert_eq!(report.taste_runs, 3);
        assert_eq!(report.taste_models.len(), 1);
        assert_eq!(report.taste_models[0].model_id, "gpt-4o-mini");
        assert_eq!(report.taste_models[0].replies, 2);
        assert_eq!(report.taste_models[0].prompt_tokens, 3_800);
        assert_eq!(report.taste_timeline.len(), 1);
        assert_eq!(report.taste_timeline[0].bucket, "2026-10-01");
        assert_eq!(report.taste_timeline[0].model_id, "gpt-4o-mini");
        assert_eq!(report.taste_timeline[0].completion_tokens, 270);
    }

    /// Adds one API request, the way the endpoint records one.
    fn insert_api(
        connection: &Connection,
        date: &str,
        model: &str,
        provider: &str,
        prompt: i64,
        completion: i64,
        error: Option<&str>,
    ) {
        connection
            .execute(
                "INSERT INTO api_usage
                   (created_at,key_id,requested_model,model_id,provider_id,
                    prompt_tokens,completion_tokens,streamed,error)
                 VALUES (?1,'k1',?2,?2,?3,?4,?5,0,?6)",
                params![date, model, provider, prompt, completion, error],
            )
            .unwrap();
    }

    /// **The API's figures are their own too.** They never leak into the
    /// conversation totals, and a failed request still counts as a request while
    /// contributing no tokens -- it happened, and a run of failures is what a
    /// reader wants to see.
    #[test]
    fn api_usage_is_reported_apart_and_failures_still_count() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        insert_api(&connection, "2026-10-01T11:00:00.000Z", "gpt-5", "openai", 900, 100, None);
        insert_api(&connection, "2026-10-01T12:00:00.000Z", "gpt-5", "openai", 800, 50, None);
        // A request that reached a provider and failed: no figures, but it still
        // happened.
        insert_api(
            &connection,
            "2026-10-01T13:00:00.000Z",
            "gpt-5",
            "openai",
            0,
            0,
            Some("provider refused"),
        );

        let report =
            build_report(&connection, "2026-10-01", None, "7d", "substr(created_at,1,10)").unwrap();

        assert_eq!(report.total_tokens, 140, "conversation totals are untouched");
        assert_eq!(report.api_prompt_tokens, 1_700);
        assert_eq!(report.api_completion_tokens, 150);
        assert_eq!(report.api_total_tokens, 1_850);
        assert_eq!(report.api_requests, 3, "a failure is still a request");
        assert_eq!(report.api_models.len(), 1);
        assert_eq!(report.api_models[0].model_id, "gpt-5");
        assert_eq!(report.api_models[0].requests, 3);
        assert_eq!(report.api_models[0].prompt_tokens, 1_700);
        assert_eq!(report.api_timeline.len(), 1);
        assert_eq!(report.api_timeline[0].bucket, "2026-10-01");
        assert_eq!(report.api_timeline[0].completion_tokens, 150);
    }

    /// The comparison window measures the API separately, so the two never
    /// contaminate each other: the conversation totals in the earlier window are
    /// unchanged by a request the endpoint answered.
    #[test]
    fn the_api_spend_never_reaches_the_conversation_total() {
        let connection = fixture();
        insert_api(&connection, "2026-09-20T10:00:00.000Z", "gpt-5", "openai", 300, 100, None);
        insert_api(&connection, "2026-10-05T10:00:00.000Z", "gpt-5", "openai", 900, 300, None);
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-05T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        let report = build_report(
            &connection,
            "2026-10-01",
            Some("2026-09-01"),
            "month",
            "substr(created_at,1,10)",
        )
        .unwrap();
        assert_eq!(report.api_total_tokens, 1_200);
        assert_eq!(report.total_tokens, 140, "the API's spend stays its own");
        assert_eq!(report.previous.total_tokens, 0, "and so does the earlier window");
    }

    fn insert_session(connection: &Connection, id: &str, title: &str, date: &str) {
        connection
            .execute(
                "INSERT INTO sessions (id,title,created_at) VALUES (?1,?2,?3)",
                params![id, title, date],
            )
            .unwrap();
    }

    /// Adds a message and keeps the session rollup in step, the way
    /// `save_chat_session` does inside its transaction.
    fn insert_message(
        connection: &Connection,
        id: &str,
        session: &str,
        role: &str,
        date: &str,
        model: Option<&str>,
        provider: Option<&str>,
        prompt: Option<i64>,
        completion: Option<i64>,
    ) {
        connection
            .execute(
                "INSERT INTO messages (id,session_id,role,created_at,model_id,provider_id,prompt_tokens,completion_tokens)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![id, session, role, date, model, provider, prompt, completion],
            )
            .unwrap();
        // The rollup columns start NULL, and NULL + n is NULL in SQL, so they
        // are coalesced on the way in. `save_chat_session` writes the absolute
        // totals rather than incrementing, but the fixture accumulates per
        // message so it mirrors that end state.
        connection
            .execute(
                "UPDATE sessions SET
                     prompt_tokens = COALESCE(prompt_tokens, 0) + ?2,
                     completion_tokens = COALESCE(completion_tokens, 0) + ?3
                 WHERE id = ?1",
                params![session, prompt.unwrap_or(0), completion.unwrap_or(0)],
            )
            .unwrap();
    }

    /// A reply that also reported a cache figure.
    ///
    /// Separate from `insert_message` rather than an extra argument on it,
    /// because "the provider reported no cache figure" is the *normal* case for
    /// most of the suite and making every call pass `None` would say nothing.
    fn insert_cached_reply(
        connection: &Connection,
        id: &str,
        session: &str,
        date: &str,
        prompt: i64,
        completion: i64,
        cached: i64,
    ) {
        insert_message(
            connection,
            id,
            session,
            "assistant",
            date,
            Some("m"),
            Some("p"),
            Some(prompt),
            Some(completion),
        );
        connection
            .execute(
                "UPDATE messages SET cached_tokens = ?2 WHERE id = ?1",
                params![id, cached],
            )
            .unwrap();
    }

    /// A cache hit rate is only shown when a provider reported one, and it is
    /// measured only over the replies that did.
    ///
    /// A reply from a provider that reports nothing leaves NULL and must not
    /// count as a zero-hit reply: folding those in would report a rate lower than
    /// any provider achieved.
    #[test]
    fn cache_hits_ignore_replies_that_reported_no_figure() {
        let connection = fixture();
        insert_session(&connection, "s1", "Cached", "2026-10-01");
        // Two replies that reported a cache figure: 400 of 1000 prompt tokens.
        insert_cached_reply(&connection, "m1", "s1", "2026-10-01", 1000, 50, 400);
        insert_cached_reply(&connection, "m2", "s1", "2026-10-01", 1000, 50, 300);
        // One that reported nothing at all.
        insert_message(
            &connection,
            "m3",
            "s1",
            "assistant",
            "2026-10-01",
            Some("m"),
            Some("p"),
            Some(5000),
            Some(50),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "30d",
            "substr(created_at,1,10)",
        )
        .unwrap();
        assert_eq!(report.cached_tokens, 700);
        // 2000, not 7000: the unreported reply is excluded from both sides, so
        // the rate is a like-for-like ratio rather than a diluted one.
        assert_eq!(report.cache_prompt_tokens, 2000);
        assert_eq!(report.cache_reported_replies, 2);
    }

    /// A provider that reports no cache figure yields an unknown, not a zero.
    ///
    /// The page has to be able to tell these apart: "nothing was cached" is a
    /// figure worth showing and "the provider never said" is not.
    #[test]
    fn a_provider_that_reports_no_cache_figure_reports_zero_replies_not_zero_hits() {
        let connection = fixture();
        insert_session(&connection, "s1", "Uncached", "2026-10-01");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01",
            Some("m"),
            Some("p"),
            Some(1000),
            Some(50),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "30d",
            "substr(created_at,1,10)",
        )
        .unwrap();
        assert_eq!(report.cache_reported_replies, 0);
        assert_eq!(report.cached_tokens, 0);
    }

    #[test]
    fn totals_sum_prompt_and_completion_tokens() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "user",
            "2026-10-01T10:00:00.000Z",
            None,
            None,
            None,
            None,
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        insert_message(
            &connection,
            "m3",
            "s1",
            "assistant",
            "2026-10-02T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(60),
            Some(20),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "30d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.sessions, 1);
        assert_eq!(report.user_messages, 1);
        assert_eq!(report.assistant_messages, 2);
        assert_eq!(report.prompt_tokens, 160);
        assert_eq!(report.completion_tokens, 60);
        assert_eq!(report.total_tokens, 220);
    }

    /// The reply's *spend* is the sum of every round it made, and the columns
    /// `prompt_tokens` / `completion_tokens` hold only its last one. A report that
    /// read those counted a tool-using reply as a fraction of what it cost, which
    /// is why a long agent conversation showed 1.2M against millions actually
    /// spent.
    #[test]
    fn totals_prefer_the_reply_spend_over_its_last_round() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(200),
            Some(40),
        );
        connection
            .execute(
                "UPDATE messages SET used_prompt_tokens=1200, used_completion_tokens=140 WHERE id='m1'",
                [],
            )
            .unwrap();

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "30d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.prompt_tokens, 1200);
        assert_eq!(report.completion_tokens, 140);
        assert_eq!(report.total_tokens, 1340);
        // The per-model and per-day series must read the same figure as the card.
        assert_eq!(report.models[0].prompt_tokens, 1200);
        assert_eq!(report.timeline[0].prompt_tokens, 1200);
    }

    #[test]
    fn tokens_outside_the_range_are_excluded() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-09-01T10:00:00.000Z");
        insert_session(&connection, "s2", "Second", "2026-10-05T10:00:00.000Z");
        insert_message(
            &connection,
            "old",
            "s1",
            "assistant",
            "2026-09-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(999),
            Some(999),
        );
        insert_message(
            &connection,
            "new",
            "s2",
            "assistant",
            "2026-10-05T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(5),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.sessions, 1);
        assert_eq!(report.prompt_tokens, 10);
        assert_eq!(report.completion_tokens, 5);
        assert_eq!(report.assistant_messages, 1);
    }

    #[test]
    fn timeline_buckets_by_the_supplied_expression() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T09:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(4),
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T18:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(5),
            Some(6),
        );
        insert_message(
            &connection,
            "m3",
            "s1",
            "assistant",
            "2026-10-02T11:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(7),
            Some(8),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.timeline.len(), 2);
        assert_eq!(report.timeline[0].bucket, "2026-10-01");
        assert_eq!(report.timeline[0].prompt_tokens, 15);
        assert_eq!(report.timeline[0].completion_tokens, 10);
        assert_eq!(report.timeline[1].bucket, "2026-10-02");
        assert_eq!(report.timeline[1].prompt_tokens, 7);
        assert_eq!(report.timeline[1].completion_tokens, 8);
    }

    #[test]
    fn model_timeline_splits_the_series_by_model() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T09:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(4),
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T11:00:00.000Z",
            Some("step"),
            Some("kilo"),
            Some(20),
            Some(9),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        // The aggregate view carries one bucket holding both replies' totals,
        // while the per-model view carries one entry per model for that same
        // bucket. The two sum to the same figure, which is the point: one is the
        // same data drawn without the split.
        assert_eq!(report.timeline.len(), 1);
        assert_eq!(report.timeline[0].prompt_tokens, 30);
        assert_eq!(report.model_timeline.len(), 2);
        let by_model: Vec<(&str, i64, i64)> = report
            .model_timeline
            .iter()
            .map(|entry| {
                (
                    entry.model_id.as_str(),
                    entry.prompt_tokens,
                    entry.completion_tokens,
                )
            })
            .collect();
        assert!(by_model.contains(&("gpt", 10, 4)));
        assert!(by_model.contains(&("step", 20, 9)));
    }

    #[test]
    fn model_timeline_keeps_the_busiest_models_and_drops_the_tail() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        // One more model than the limit, so the drop is actually exercised.
        for index in 0..=MODEL_SERIES_LIMIT {
            insert_message(
                &connection,
                &format!("m{index}"),
                "s1",
                "assistant",
                "2026-10-01T09:00:00.000Z",
                Some(&format!("model-{index}")),
                Some("openai"),
                Some(1),
                // Later models generate fewer tokens, so the ranking is
                // unambiguous and the quietest one is the one dropped.
                Some((index + 1) as i64),
            );
        }

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.models.len(), MODEL_SERIES_LIMIT + 1);
        assert_eq!(report.model_timeline.len(), MODEL_SERIES_LIMIT);
        // The quietest model is the one excluded, and every kept model is
        // busier than it.
        let kept: Vec<&str> = report
            .model_timeline
            .iter()
            .map(|entry| entry.model_id.as_str())
            .collect();
        assert!(!kept.contains(&"model-0"));
        assert!(kept.contains(&"model-1"));
    }

    #[test]
    fn model_timeline_ignores_a_reply_that_reported_no_usage() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T09:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(4),
        );
        // A reply that failed or was stopped reports nothing. Counting it would
        // claim the model spent nothing in that bucket, which reads as an idle
        // period rather than a missing measurement.
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T12:00:00.000Z",
            Some("other"),
            Some("openai"),
            None,
            None,
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.model_timeline.len(), 1);
        assert_eq!(report.model_timeline[0].model_id, "gpt");
    }

    #[test]
    fn messages_without_token_metrics_still_count_as_activity() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        // A user message and a failed reply carry no metrics, so token columns
        // are NULL. They must still appear in the activity counts.
        insert_message(
            &connection,
            "m1",
            "s1",
            "user",
            "2026-10-01T10:00:00.000Z",
            None,
            None,
            None,
            None,
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            None,
            None,
        );
        insert_message(
            &connection,
            "m3",
            "s1",
            "tool",
            "2026-10-01T10:00:07.000Z",
            None,
            None,
            None,
            None,
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.user_messages, 1);
        assert_eq!(report.assistant_messages, 1);
        assert_eq!(report.searches, 1);
        assert_eq!(report.prompt_tokens, 0);
        assert_eq!(report.completion_tokens, 0);
        // The timeline only plots measured replies, so it stays empty.
        assert!(report.timeline.is_empty());
    }

    /// The session figures come from the `sessions` rollup, so a report agrees
    /// with the per-message sum. The two must not be able to drift apart,
    /// because the page shows both.
    #[test]
    fn session_figures_come_from_the_rollup_and_match_the_message_totals() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(24),
            Some(66),
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T10:01:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(6),
            Some(4),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.session_usage.len(), 1);
        let session = &report.session_usage[0];
        assert_eq!(session.prompt_tokens, 30);
        assert_eq!(session.completion_tokens, 70);
        // The rollup and the direct aggregate must agree.
        assert_eq!(session.prompt_tokens, report.prompt_tokens);
        assert_eq!(session.completion_tokens, report.completion_tokens);
        assert_eq!(session.message_count, 2);
    }

    #[test]
    fn models_group_by_model_and_provider() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:00.000Z",
            Some("gpt-4o"),
            Some("openai"),
            Some(10),
            Some(4),
        );
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T10:01:00.000Z",
            Some("gpt-4o"),
            Some("openai"),
            Some(20),
            Some(8),
        );
        // Same model name behind a different provider is a separate row.
        insert_message(
            &connection,
            "m3",
            "s1",
            "assistant",
            "2026-10-01T10:02:00.000Z",
            Some("gpt-4o"),
            Some("groq"),
            Some(5),
            Some(2),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.models.len(), 2);
        let openai = report
            .models
            .iter()
            .find(|m| m.provider_id == "openai")
            .unwrap();
        assert_eq!(openai.replies, 2);
        assert_eq!(openai.prompt_tokens, 30);
        assert_eq!(openai.completion_tokens, 12);
    }

    /// The comparison window is the one before `since`, and it is measured on
    /// its own rows rather than by subtracting the current period's figures.
    #[test]
    fn previous_figures_come_from_the_window_before_since() {
        let connection = fixture();
        insert_session(&connection, "old", "Older", "2026-09-25T10:00:00.000Z");
        insert_message(
            &connection,
            "p1",
            "old",
            "user",
            "2026-09-25T10:00:00.000Z",
            None,
            None,
            None,
            None,
        );
        insert_message(
            &connection,
            "p2",
            "old",
            "assistant",
            "2026-09-25T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        connection
            .execute(
                "UPDATE messages SET metrics_json = ?2 WHERE id = ?1",
                params![
                    "p2",
                    r#"{"prompt_tokens":100,"completion_tokens":40,"requests":2}"#
                ],
            )
            .unwrap();
        insert_taste(
            &connection,
            "2026-09-25T11:00:00.000Z",
            Some("gpt-4o-mini"),
            "openai",
            Some(2_000),
            Some(100),
        );

        insert_session(&connection, "new", "Newer", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "c1",
            "new",
            "user",
            "2026-10-01T10:00:00.000Z",
            None,
            None,
            None,
            None,
        );
        insert_message(
            &connection,
            "c2",
            "new",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(5),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            Some("2026-09-24"),
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        // The current period is untouched by the comparison window.
        assert_eq!(report.sessions, 1);
        assert_eq!(report.user_messages, 1);
        assert_eq!(report.prompt_tokens, 10);
        assert_eq!(report.total_tokens, 15);
        assert_eq!(report.taste_total_tokens, 0);

        assert_eq!(report.previous.sessions, 1);
        assert_eq!(report.previous.user_messages, 1);
        assert_eq!(report.previous.assistant_messages, 1);
        assert_eq!(report.previous.searches, 0);
        assert_eq!(report.previous.prompt_tokens, 100);
        assert_eq!(report.previous.completion_tokens, 40);
        assert_eq!(report.previous.total_tokens, 140);
        assert_eq!(report.previous.requests, 2);
        assert_eq!(report.previous.models, 1);
        assert_eq!(report.previous.taste_total_tokens, 2_100);
    }

    /// The two windows tile: the day `since` names is in the current period and
    /// not in the previous one, so a figure cannot be counted twice.
    #[test]
    fn the_boundary_day_belongs_to_the_current_period_only() {
        let connection = fixture();
        insert_session(&connection, "s1", "Boundary", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(5),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            Some("2026-10-01"),
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        // An empty window: `>= 2026-10-01 AND < 2026-10-01` matches nothing.
        assert_eq!(report.previous.sessions, 0);
        assert_eq!(report.previous.total_tokens, 0);
        // While the day itself is in the current period.
        assert_eq!(report.total_tokens, 15);
    }

    /// The previous period's cache figures are narrowed to the replies that
    /// reported one, exactly as the current period's are. Comparing a
    /// like-for-like rate with a diluted one would make every period look worse.
    #[test]
    fn previous_cache_figures_ignore_replies_that_reported_no_figure() {
        let connection = fixture();
        insert_session(&connection, "old", "Older", "2026-09-25T10:00:00.000Z");
        insert_cached_reply(
            &connection,
            "p1",
            "old",
            "2026-09-25T10:00:00.000Z",
            1_000,
            50,
            400,
        );
        insert_message(
            &connection,
            "p2",
            "old",
            "assistant",
            "2026-09-25T11:00:00.000Z",
            Some("m"),
            Some("p"),
            Some(5_000),
            Some(50),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            Some("2026-09-24"),
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.previous.cached_tokens, 400);
        assert_eq!(report.previous.cache_prompt_tokens, 1_000);
        assert_eq!(report.previous.cache_reported_replies, 1);
    }

    /// No previous window is zeroes rather than an error: a caller with nothing
    /// to compare against still gets a report, and the page draws no change.
    #[test]
    fn no_previous_window_reports_zeroes() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(5),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.total_tokens, 15);
        assert_eq!(report.previous.total_tokens, 0);
        assert_eq!(report.previous.sessions, 0);
        assert_eq!(report.previous.models, 0);
    }

    /// A request is one call to the model, and a tool call is a step inside a
    /// reply. Neither can be read from the row counts: one reply is one row but
    /// may be several requests, and no row is written for a tool at all.
    #[test]
    fn requests_and_tool_calls_are_read_from_the_reply_itself() {
        let connection = fixture();
        insert_session(&connection, "s1", "First", "2026-10-01T10:00:00.000Z");
        insert_message(
            &connection,
            "m1",
            "s1",
            "assistant",
            "2026-10-01T10:00:05.000Z",
            Some("gpt"),
            Some("openai"),
            Some(100),
            Some(40),
        );
        connection
            .execute(
                "UPDATE messages SET metrics_json = ?2, activity_json = ?3 WHERE id = ?1",
                params![
                    "m1",
                    r#"{"prompt_tokens":100,"completion_tokens":40,"requests":3}"#,
                    r#"[{"kind":"tool","tool":"read_file","failed":false},
                        {"kind":"tool","tool":"read_file","cached":true},
                        {"kind":"tool","tool":"grep","failed":true},
                        {"kind":"thought"}]"#,
                ],
            )
            .unwrap();
        // A reply written before the counter existed: at least one request.
        insert_message(
            &connection,
            "m2",
            "s1",
            "assistant",
            "2026-10-01T11:00:00.000Z",
            Some("gpt"),
            Some("openai"),
            Some(10),
            Some(4),
        );

        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        // 3 counted + 1 assumed, and the per-model and per-bucket figures agree.
        assert_eq!(report.requests, 4);
        assert_eq!(report.models[0].requests, 4);
        assert_eq!(report.timeline[0].requests, 4);

        assert_eq!(report.tools.len(), 2);
        let read = report
            .tools
            .iter()
            .find(|entry| entry.tool == "read_file")
            .unwrap();
        assert_eq!(read.calls, 2);
        assert_eq!(read.cached, 1);
        assert_eq!(read.failed, 0);
        let grep = report
            .tools
            .iter()
            .find(|entry| entry.tool == "grep")
            .unwrap();
        assert_eq!(grep.calls, 1);
        assert_eq!(grep.failed, 1);
    }

    #[test]
    fn empty_database_reports_zeroes_rather_than_failing() {
        let connection = fixture();
        let report = build_report(
            &connection,
            "2026-10-01",
            None,
            "7d",
            "substr(created_at,1,10)",
        )
        .unwrap();

        assert_eq!(report.sessions, 0);
        assert_eq!(report.total_tokens, 0);
        assert!(report.timeline.is_empty());
        assert!(report.session_usage.is_empty());
        assert!(report.models.is_empty());
    }
}
