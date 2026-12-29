//! What the API surface spent, one row per request.
//!
//! # Why this is its own table and not a `messages` row
//!
//! The obvious shortcut -- write the request as a hidden session with a hidden
//! assistant turn -- would put every call in the `sessions` table and require the
//! sidebar's list query to learn one more kind to exclude. A client that polls is a
//! request every few seconds, and that is a table the sidebar reads growing without
//! bound to describe something it must never show.
//!
//! It also would not be true. A conversation is something the user can open and read
//! and continue; an API request is exchanged and forgotten. `taste_runs` already set
//! this precedent -- a cost that belongs on the statistics page and nowhere else gets
//! its own table rather than a fake conversation.
//!
//! # Why the model is stored as two columns
//!
//! The statistics page groups by `(model_id, provider_id)` everywhere else, and the
//! model labels resolve a display name from exactly that pair. A local model is
//! stored with its own id and an empty provider, which is the same shape a local
//! reply already has on `messages`.

use rusqlite::params;

use super::{utc_now, Database};

/// One request's cost.
#[derive(Debug, Clone)]
pub struct NewApiUsage {
    /// The key that made the call. Kept so a future per-key limit has something to
    /// count, and so a row can be explained without guessing.
    pub key_id: String,
    /// The id the caller asked for, as it arrived, for the same reason.
    pub requested_model: String,
    pub model_id: String,
    pub provider_id: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: Option<i64>,
    /// Whether the answer streamed. Reported rather than inferred: it is the one
    /// fact about a request that cannot be recovered from its figures.
    pub streamed: bool,
    /// Why the request failed, when it did. A failed request still wrote a row: it
    /// was still a call that cost the machine time, and a run of failures is
    /// something a user wants to see.
    pub error: Option<String>,
}

impl Database {
    /// Records one API request.
    ///
    /// Best-effort by design: the caller has already produced (or failed to produce)
    /// an answer, and a statistics row that could not be written must not turn a good
    /// answer into an error. The caller logs the failure.
    pub fn record_api_usage(&self, usage: &NewApiUsage) -> Result<(), String> {
        let connection = self.connection.lock().map_err(|error| error.to_string())?;
        connection
            .execute(
                "INSERT INTO api_usage
                   (created_at,key_id,requested_model,model_id,provider_id,
                    prompt_tokens,completion_tokens,cached_tokens,streamed,error)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    utc_now(),
                    usage.key_id,
                    usage.requested_model,
                    usage.model_id,
                    usage.provider_id,
                    usage.prompt_tokens,
                    usage.completion_tokens,
                    usage.cached_tokens,
                    if usage.streamed { 1 } else { 0 },
                    usage.error,
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// When one key last authenticated a request.
    ///
    /// Read from `api_usage` rather than kept in the settings record so the two
    /// cannot disagree: the settings record is written whole by the page, and a
    /// `last_used_at` on it would be overwritten by the next save with whatever the
    /// page happened to hold.
    pub fn api_key_last_used(&self, key_id: &str) -> Result<Option<String>, String> {
        let connection = self.connection.lock().map_err(|error| error.to_string())?;
        connection
            .query_row(
                "SELECT MAX(created_at) FROM api_usage WHERE key_id = ?1",
                params![key_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(key: &str, model: &str) -> NewApiUsage {
        NewApiUsage {
            key_id: key.to_string(),
            requested_model: model.to_string(),
            model_id: model.to_string(),
            provider_id: "openai".to_string(),
            prompt_tokens: 10,
            completion_tokens: 5,
            cached_tokens: None,
            streamed: true,
            error: None,
        }
    }

    /// A request is recorded and readable back through the same table the statistics
    /// page will query.
    #[test]
    fn a_request_is_recorded() {
        let database = Database::open_in_memory();
        database.record_api_usage(&usage("k1", "gpt-5")).unwrap();
        assert!(database.api_key_last_used("k1").unwrap().is_some());
    }

    /// A key that never called has no stamp, which is different from an old one.
    #[test]
    fn a_key_that_never_called_has_no_stamp() {
        let database = Database::open_in_memory();
        assert_eq!(database.api_key_last_used("nobody").unwrap(), None);
    }

    /// The figures land in the columns the statistics aggregates read.
    #[test]
    fn the_token_figures_are_stored_as_columns() {
        let database = Database::open_in_memory();
        database.record_api_usage(&usage("k1", "gpt-5")).unwrap();
        let connection = database.connection.lock().unwrap();
        let (prompt, completion): (i64, i64) = connection
            .query_row(
                "SELECT prompt_tokens, completion_tokens FROM api_usage",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((prompt, completion), (10, 5));
    }
}
