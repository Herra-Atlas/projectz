//! What a caller may name, and what it is allowed to reach.
//!
//! # Why a key carries its own model list
//!
//! A key is a *scope* rather than a password -- one for a phone that reaches two
//! local models, one for a script that reaches a paid provider, and revoking
//! either says nothing about the other.
//!
//! # Why the resolution lives here and not in the route
//!
//! `AiRuntime::resolve_selection` already knows how a stored selection becomes a
//! live endpoint, and `LocalModelManager` already knows how a local one loads and
//! waits. Both are the app's own machinery. A second implementation of "which
//! model did they mean" is exactly the second opinion that ends up disagreeing with
//! the loader, so this module decides *whether* a key may name a model and hands
//! the naming itself to the code that already does it.

use serde_json::Value;

use crate::ai::local::LocalModel;
use crate::ai::remote::types::Endpoint;

use super::auth::Refusal;
use super::settings::ApiKey;

/// One reachable model, as the API sees it.
///
/// # Two identities, and why
///
/// `key` is the app's own routing identity: `endpoint:model` for a remote model, and
/// the registered row's id for a local one. It is unambiguous, and both of its
/// halves are UUIDs, which is exactly why it must not be what `/v1/models` reports:
/// a client draws the `id` field and nothing else, so reporting the key puts a hash
/// in every model dropdown pointed at this app.
///
/// `id` is the name instead: `<provider>/<model>` for a remote model, the GGUF's own
/// stem for a local one. `find` still accepts the key, so a client configured
/// before this change keeps working.
#[derive(Debug, Clone)]
pub struct Reachable {
    /// What `/v1/models` reports, and what a caller sends back in `model`.
    pub id: String,
    /// The routing identity the app stores. Accepted by `find`, never reported.
    pub key: String,
    /// The bare model name -- the provider's model string, or the GGUF's stem.
    pub name: String,
    /// Who answers: the provider's Settings name, or `local`.
    pub owner: String,
    pub selection: Value,
    pub local: bool,
}

/// The models one key may reach, resolved against what is actually installed.
///
/// **A selection that no longer resolves is dropped rather than shown.** A provider
/// the user deleted, or a GGUF they removed, would otherwise appear in
/// `GET /v1/models` and then fail the moment it was used -- a row that can never
/// answer. The list is the truth about what this key can reach *now*.
pub fn reachable(key: &ApiKey, endpoints: &[Endpoint], local_models: &[LocalModel]) -> Vec<Reachable> {
    let mut out: Vec<Reachable> = Vec::new();
    for selection in &key.models {
        if let Some(id) = selection
            .get("localModelId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        {
            let Some(model) = local_models.iter().find(|model| model.id == id) else {
                continue;
            };
            out.push(Reachable {
                // The GGUF's own stem. A local model has no provider to disambiguate
                // it, and its name is the only thing a reader can recognise.
                id: model.name.clone(),
                key: id.to_string(),
                name: model.name.clone(),
                owner: "local".to_string(),
                selection: selection.clone(),
                local: true,
            });
            continue;
        }
        let endpoint_id = selection.get("endpointId").and_then(Value::as_str);
        let model_name = selection.get("model").and_then(Value::as_str);
        let (Some(endpoint_id), Some(model_name)) = (endpoint_id, model_name) else {
            continue;
        };
        let Some(endpoint) = endpoints
            .iter()
            .find(|endpoint| endpoint.id == endpoint_id && endpoint.enabled)
        else {
            continue;
        };
        let provider = endpoint.name.trim();
        out.push(Reachable {
            // `<provider>/<model>`, the shape a client already understands as a
            // namespaced model. A provider with no name falls back to the model
            // alone rather than reporting `/gpt-5`.
            id: if provider.is_empty() {
                model_name.to_string()
            } else {
                format!("{provider}/{model_name}")
            },
            key: model_id(endpoint_id, model_name),
            name: model_name.to_string(),
            owner: provider.to_string(),
            selection: selection.clone(),
            local: false,
        });
    }
    // One row per model first: two selections that name the same provider and model
    // are the same thing, and this is the only comparison that is always exact.
    out.sort_by(|left, right| left.key.cmp(&right.key));
    out.dedup_by(|left, right| left.key == right.key);
    // Then make the names we report unique. A name is not an identity: two
    // providers may both be called "OpenAI", and two GGUF files in different
    // folders may share a stem. A duplicated `id` in `/v1/models` is a client
    // picking whichever it saw first, so the later row is numbered.
    let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    for model in &mut out {
        if taken.insert(model.id.clone()) {
            continue;
        }
        for suffix in 2.. {
            let candidate = format!("{} ({suffix})", model.id);
            if taken.insert(candidate.clone()) {
                model.id = candidate;
                break;
            }
        }
    }
    out.sort_by(|left, right| left.id.cmp(&right.id));
    out
}

/// The routing identity of a remote model, as the app stores it.
///
/// `endpoint:model`, and it is deliberately **not** what `/v1/models` reports: the
/// endpoint half is a UUID, so a client drawing the id would show a hash.
pub fn model_id(endpoint_id: &str, model: &str) -> String {
    format!("{endpoint_id}:{model}")
}

/// Finds the model a request named, or refuses by name.
///
/// Three spellings are accepted, because a client can hold any of them:
///
/// - the reported `id` -- what `GET /v1/models` just gave it, and the normal path;
/// - the routing `key` -- what an older build reported, so a client configured
///   before the ids became names keeps working;
/// - the bare model name -- clients frequently default to `gpt-4o-mini`-style short
///   names, and a key scoped to one model should not fail because its caller did
///   not know it was namespaced.
///
/// The refusal lists the ids that *would* work, because the commonest failure here
/// is a client configured for one key that sent a name another key was given.
pub fn find<'a>(models: &'a [Reachable], requested: &str) -> Result<&'a Reachable, Refusal> {
    if let Some(found) = models.iter().find(|model| model.id == requested) {
        return Ok(found);
    }
    if let Some(found) = models.iter().find(|model| model.key == requested) {
        return Ok(found);
    }
    let by_name: Vec<&Reachable> = models
        .iter()
        .filter(|model| model.name == requested)
        .collect();
    if by_name.len() == 1 {
        return Ok(by_name[0]);
    }
    let available: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    if available.is_empty() {
        return Err(Refusal::not_found(
            "This API key has no models assigned. Add one in Settings → API.",
        ));
    }
    Err(Refusal::not_found(format!(
        "No model `{requested}` is available to this API key. Available: {}.",
        available.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn endpoint(id: &str, name: &str) -> Endpoint {
        Endpoint {
            id: id.to_string(),
            name: name.to_string(),
            base_url: "https://example.test/v1".to_string(),
            api_key: String::new(),
            models: vec!["m".to_string()],
            disabled_models: Vec::new(),
            enabled: true,
        }
    }

    fn local(id: &str, name: &str) -> LocalModel {
        LocalModel {
            id: id.to_string(),
            name: name.to_string(),
            path: "C:/models/a.gguf".to_string(),
            size_bytes: 1,
            present: true,
            quantization: None,
            context_length: None,
            engine_id: None,
            sees_images: None,
            hears_audio: None,
            speaks: None,
            runtime: "llama".to_string(),
        }
    }

    fn key(models: Vec<Value>) -> ApiKey {
        ApiKey {
            id: "k".into(),
            hash: "h".into(),
            models,
            ..ApiKey::default()
        }
    }

    /// **A key reaches what it names and nothing else.** A model installed on this
    /// machine but absent from the key's list is not in its catalogue.
    #[test]
    fn a_key_reaches_only_what_it_names() {
        let endpoints = vec![endpoint("openai", "OpenAI")];
        let locals = vec![local("g1", "Qwen")];
        let listed = reachable(
            &key(vec![json!({ "endpointId": "openai", "model": "gpt-5" })]),
            &endpoints,
            &locals,
        );
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "OpenAI/gpt-5");
        assert_eq!(listed[0].key, "openai:gpt-5");
        assert!(find(&listed, "g1").is_err(), "a local model was not granted");
    }

    /// **The reportable id is a name, never the routing key.** `id`'s halves are a
    /// provider UUID and -- for a local model -- nothing but a UUID, so reporting it
    /// puts a hash where a model name should be.
    #[test]
    fn the_reported_id_is_a_name_and_never_a_uuid() {
        const PROVIDER: &str = "9a06d350-dd45-4b24-839d-04a7d9f51956";
        const LOCAL: &str = "1f2d3c4b-0000-4000-8000-aaaaaaaaaaaa";
        let endpoints = vec![endpoint(PROVIDER, "Ollama")];
        let locals = vec![local(LOCAL, "Qwen3.5-4B")];
        let listed = reachable(
            &key(vec![
                json!({ "endpointId": PROVIDER, "model": "llama3" }),
                json!({ "localModelId": LOCAL }),
            ]),
            &endpoints,
            &locals,
        );
        assert_eq!(listed.len(), 2);

        let remote = listed.iter().find(|model| !model.local).expect("a provider row");
        assert_eq!(remote.id, "Ollama/llama3");
        assert_eq!(remote.owner, "Ollama");
        assert!(!remote.id.contains(PROVIDER), "{}", remote.id);

        let local_row = listed.iter().find(|model| model.local).expect("a local row");
        assert_eq!(local_row.id, "Qwen3.5-4B");
        assert_eq!(local_row.owner, "local");
        assert!(!local_row.id.contains(LOCAL), "{}", local_row.id);
        assert_eq!(local_row.key, LOCAL);
    }

    /// A client configured before the ids became names keeps working.
    #[test]
    fn every_spelling_a_client_can_hold_still_resolves() {
        let endpoints = vec![endpoint("openai", "OpenAI")];
        let listed = reachable(
            &key(vec![json!({ "endpointId": "openai", "model": "gpt-5" })]),
            &endpoints,
            &[],
        );
        assert_eq!(find(&listed, "OpenAI/gpt-5").expect("the id").id, "OpenAI/gpt-5");
        assert_eq!(
            find(&listed, "openai:gpt-5").expect("the stored key").id,
            "OpenAI/gpt-5"
        );
        assert_eq!(find(&listed, "gpt-5").expect("the bare name").id, "OpenAI/gpt-5");
    }

    /// Two providers may share a name, so the later row is numbered rather than
    /// dropped. Both stay reachable by their own routing key.
    #[test]
    fn a_duplicate_name_is_numbered_rather_than_dropped() {
        let endpoints = vec![endpoint("a", "OpenAI"), endpoint("b", "OpenAI")];
        let listed = reachable(
            &key(vec![
                json!({ "endpointId": "a", "model": "gpt-5" }),
                json!({ "endpointId": "b", "model": "gpt-5" }),
            ]),
            &endpoints,
            &[],
        );
        assert_eq!(listed.len(), 2, "neither provider's model may vanish");
        let ids: Vec<&str> = listed.iter().map(|model| model.id.as_str()).collect();
        assert!(ids.contains(&"OpenAI/gpt-5"), "{ids:?}");
        assert!(ids.contains(&"OpenAI/gpt-5 (2)"), "{ids:?}");
        assert_eq!(find(&listed, "b:gpt-5").expect("b's model").key, "b:gpt-5");
    }

    /// A selection that no longer resolves is dropped, not listed and broken.
    #[test]
    fn a_removed_provider_is_dropped_from_the_catalogue() {
        let endpoints = vec![endpoint("openai", "OpenAI")];
        let listed = reachable(
            &key(vec![
                json!({ "endpointId": "gone", "model": "x" }),
                json!({ "localModelId": "deleted" }),
            ]),
            &endpoints,
            &[],
        );
        assert!(listed.is_empty());
    }

    /// A bare model name is accepted when exactly one reachable model answers to it;
    /// an ambiguous one is refused rather than guessed.
    #[test]
    fn a_bare_name_finds_its_model_and_an_ambiguous_one_is_refused() {
        let endpoints = vec![endpoint("a", "A"), endpoint("b", "B")];
        let one = reachable(
            &key(vec![json!({ "endpointId": "a", "model": "same" })]),
            &endpoints,
            &[],
        );
        assert_eq!(find(&one, "same").expect("unambiguous").key, "a:same");

        let two = reachable(
            &key(vec![
                json!({ "endpointId": "a", "model": "same" }),
                json!({ "endpointId": "b", "model": "same" }),
            ]),
            &endpoints,
            &[],
        );
        assert!(find(&two, "same").is_err(), "two answers must not be a guess");
    }

    /// The refusal names what would work, readably, and never a routing key.
    #[test]
    fn a_refusal_lists_the_models_that_would_work() {
        let endpoints = vec![endpoint("a", "A")];
        let listed = reachable(
            &key(vec![json!({ "endpointId": "a", "model": "good" })]),
            &endpoints,
            &[],
        );
        let error = find(&listed, "bad").expect_err("refused");
        assert!(error.message.contains("A/good"), "{}", error.message);
        assert!(!error.message.contains("a:good"), "{}", error.message);
    }

    /// Two selections naming the same model are one row, not two.
    #[test]
    fn a_duplicate_selection_appears_once() {
        let endpoints = vec![endpoint("a", "A")];
        let listed = reachable(
            &key(vec![
                json!({ "endpointId": "a", "model": "m" }),
                json!({ "endpointId": "a", "model": "m" }),
            ]),
            &endpoints,
            &[],
        );
        assert_eq!(listed.len(), 1);
    }
}
