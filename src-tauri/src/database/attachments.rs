//! Files attached to one user turn.
//!
//! The transcript row keeps only the metadata (`messages.attachments_json`) so
//! the chat view can draw what was sent without loading its bytes. The bytes
//! live in `message_attachments`, keyed by the attachment id, and are fetched
//! only when a preview is drawn or a turn is replayed to a model.
//!
//! That split is what keeps a turn's document in the conversation: earlier the
//! attachment reached only the last user turn of the request that carried it,
//! so the stored reply knew about the file and the next turn did not. Every
//! later request now hydrates the turn's attachments by id.

use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

use crate::ai::types::ChatAttachment;
use crate::database::Database;

/// One incoming attachment's bytes, ready to be written.
pub(crate) struct StoredPayload {
    id: String,
    name: String,
    mime_type: String,
    data_base64: String,
}

/// What one incoming message's `attachments` array became, before it is
/// written: the metadata to put on the message row and the payloads to store.
pub(crate) struct PreparedAttachments {
    /// JSON for `messages.attachments_json`, absent when the turn has none.
    pub metadata_json: Option<String>,
    /// New bytes to upsert; empty when the input carried metadata only.
    pub payloads: Vec<StoredPayload>,
    /// Attachment ids this message still owns, used to drop removed ones.
    keep_ids: Vec<String>,
}

/// Reads a message's incoming attachments without touching the database.
///
/// Entries that carry `data_base64` are a fresh send and will be written; an
/// entry read back from the store has only an id, which leaves its stored
/// payload untouched. A missing id gets a deterministic fallback so the row is
/// still addressable.
pub(crate) fn parse_attachments(message_id: &str, raw: Option<&Value>) -> PreparedAttachments {
    let Some(items) = raw.and_then(Value::as_array) else {
        return PreparedAttachments {
            metadata_json: None,
            payloads: Vec::new(),
            keep_ids: Vec::new(),
        };
    };
    let mut metadata = Vec::new();
    let mut payloads = Vec::new();
    let mut keep_ids = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{message_id}:{index}"));
        let mime_type = item
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream")
            .to_string();
        if let Some(data_base64) = item.get("data_base64").and_then(Value::as_str) {
            payloads.push(StoredPayload {
                id: id.clone(),
                name: name.clone(),
                mime_type: mime_type.clone(),
                data_base64: data_base64.to_string(),
            });
        }
        keep_ids.push(id.clone());
        metadata.push(json!({ "id": id, "name": name, "mime_type": mime_type }));
    }
    let metadata_json = if metadata.is_empty() {
        None
    } else {
        serde_json::to_string(&Value::Array(metadata)).ok()
    };
    PreparedAttachments {
        metadata_json,
        payloads,
        keep_ids,
    }
}

/// Writes the payloads and drops the rows the message no longer claims.
///
/// Called after the message row exists, because the rows reference it. A
/// transcript reloaded and saved back has no bytes in hand, so its existing
/// rows stay exactly as they were.
pub(crate) fn write_attachments(
    tx: &Transaction<'_>,
    message_id: &str,
    prepared: &PreparedAttachments,
) -> Result<(), String> {
    for payload in &prepared.payloads {
        tx.execute(
            "INSERT INTO message_attachments (id,message_id,name,mime_type,data_base64)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(id) DO UPDATE SET
                 message_id=excluded.message_id,
                 name=excluded.name,
                 mime_type=excluded.mime_type,
                 data_base64=excluded.data_base64",
            params![
                payload.id,
                message_id,
                payload.name,
                payload.mime_type,
                payload.data_base64,
            ],
        )
        .map_err(|error| error.to_string())?;
    }
    let keep = Value::Array(
        prepared
            .keep_ids
            .iter()
            .map(|id| Value::String(id.clone()))
            .collect(),
    );
    tx.execute(
        "DELETE FROM message_attachments
         WHERE message_id=?1 AND id NOT IN (SELECT value FROM json_each(?2))",
        params![message_id, keep.to_string()],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

impl Database {
    /// The payload behind one attachment id.
    ///
    /// Used by the chat view to draw an image preview once its message is
    /// reopened, and by the request path to replay a stored turn.
    pub fn read_message_attachment(&self, id: &str) -> Result<Option<ChatAttachment>, String> {
        let connection = self.connection.lock().map_err(|error| error.to_string())?;
        connection
            .query_row(
                "SELECT name, mime_type, data_base64 FROM message_attachments WHERE id=?1",
                [id],
                |row| {
                    Ok(ChatAttachment {
                        name: row.get(0)?,
                        mime_type: row.get(1)?,
                        data_base64: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    /// Fills every stored attachment a request refers to, in place.
    ///
    /// The transcript carries the ids only; fetching the bytes here once per
    /// send keeps them out of the webview and out of every IPC round trip.
    pub fn hydrate_message_attachments(
        &self,
        messages: &mut [crate::ai::types::ChatMessage],
    ) -> Result<(), String> {
        let connection = self.connection.lock().map_err(|error| error.to_string())?;
        let mut statement = connection
            .prepare_cached(
                "SELECT name, mime_type, data_base64 FROM message_attachments WHERE id=?1",
            )
            .map_err(|error| error.to_string())?;
        for message in messages.iter_mut() {
            for attachment in &mut message.attachments {
                if attachment.data_base64.is_some() {
                    continue;
                }
                let Some(id) = attachment.id.as_deref() else {
                    return Err(format!(
                        "Attachment '{}' has no stored payload to replay",
                        attachment.name
                    ));
                };
                let stored: Option<(String, String, String)> = statement
                    .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .optional()
                    .map_err(|error| error.to_string())?;
                let Some((name, mime_type, data_base64)) = stored else {
                    return Err(format!(
                        "Attachment '{}' is no longer available",
                        attachment.name
                    ));
                };
                if attachment.name.is_empty() {
                    attachment.name = name;
                }
                if attachment.mime_type.is_empty() {
                    attachment.mime_type = mime_type;
                }
                attachment.data_base64 = Some(data_base64);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A file sent on turn one is still addressable when the transcript is
    /// read back, saved again without its bytes, and replayed two turns later.
    #[test]
    fn a_turns_attachment_survives_and_hydrates_for_a_later_request() {
        let database = Database::in_memory().unwrap();
        let session = json!({
            "id": "s1",
            "title": "t",
            "createdAt": "t",
            "updatedAt": "t",
            "messages": [
                {
                    "role": "user",
                    "content": "read this",
                    "attachments": [{
                        "id": "att-1",
                        "name": "paper.pdf",
                        "mime_type": "text/plain",
                        "data_base64": "cGFwZXI="
                    }]
                },
                { "role": "assistant", "content": "ok" },
                { "role": "user", "content": "what was the title?" }
            ]
        });
        database.save_chat_session(&session).unwrap();

        let stored = database.list_session_messages("s1").unwrap();
        assert_eq!(stored[0]["attachments"][0]["id"], "att-1");
        assert_eq!(stored[0]["attachments"][0]["name"], "paper.pdf");
        assert!(stored[0]["attachments"][0].get("data_base64").is_none());

        // A transcript read back carries metadata only; saving it again must
        // not erase the payload the first save wrote.
        let mut record = database.session_record("s1").unwrap();
        record["messages"] = serde_json::Value::Array(stored);
        database.save_chat_session(&record).unwrap();
        let attachment = database
            .read_message_attachment("att-1")
            .unwrap()
            .expect("stored payload");
        assert_eq!(attachment.data_base64, "cGFwZXI=");

        // Expanding the stored turns and hydrating them puts the payload back
        // on the turn that carried it -- not just the last user turn.
        let mut messages = crate::ai::history::expand(&database.list_session_messages("s1").unwrap());
        let user = messages.iter().find(|message| message.role == "user").expect("user turn");
        assert_eq!(user.attachments.len(), 1);
        assert!(user.attachments[0].data_base64.is_none());
        database.hydrate_message_attachments(&mut messages).unwrap();
        let user = messages.iter().find(|message| message.role == "user").expect("user turn");
        assert_eq!(user.attachments[0].data_base64.as_deref(), Some("cGFwZXI="));
    }
}
