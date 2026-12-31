//! Minimal provider management for the terminal interface.
//!
//! The CLI shares the desktop app's provider table. Adding here enables the
//! chosen models immediately; when no model is named we ask the provider's
//! `/models` endpoint and enable the first one so the user can start chatting
//! without switching back to the GUI. API keys are never echoed.

use std::time::Duration;

use serde_json::Value;

use crate::ai::remote::types::{models_url, Endpoint};
use crate::database::Database;

pub async fn fetch_models(base_url: &str, api_key: &str) -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("ProjectZ/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| error.to_string())?;
    let mut request = client.get(models_url(base_url));
    if !api_key.trim().is_empty() {
        request = request.bearer_auth(api_key.trim());
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach the provider: {error}"))?
        .error_for_status()
        .map_err(|error| format!("The provider refused the model list: {error}"))?;
    let payload: Value = response
        .json()
        .await
        .map_err(|error| format!("The provider returned an unreadable model list: {error}"))?;
    let models: Vec<String> = payload
        .get("data")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return Err("The provider returned no models. Pass a model id explicitly: /provider add <name> <base_url> <api_key> <model>".to_string());
    }
    Ok(models)
}

pub fn add_provider(
    database: &Database,
    name: &str,
    base_url: &str,
    api_key: &str,
    known_models: Vec<String>,
    enable_models: &[String],
) -> Result<Endpoint, String> {
    if name.trim().is_empty() || base_url.trim().is_empty() || known_models.is_empty() {
        return Err("Provider name, base URL and at least one model are required.".to_string());
    }
    let endpoint = Endpoint {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.trim().to_string(),
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        api_key: api_key.trim().to_string(),
        models: known_models,
        disabled_models: Vec::new(),
        enabled: true,
    };
    database.save_endpoint(&endpoint)?;
    // `save_endpoint` inserts every model disabled; only the model(s) the user
    // named are turned on -- an auto-fetched catalogue can hold hundreds.
    for model in enable_models {
        database.set_model_enabled(&endpoint.id, model, true)?;
    }
    Ok(endpoint)
}

pub fn remove_provider(database: &Database, id: &str) -> Result<(), String> {
    database.remove_endpoint(id)
}
